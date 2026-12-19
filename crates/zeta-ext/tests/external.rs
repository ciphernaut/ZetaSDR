//! external_decode: a program row's program run as a stage, against the fake programs
//! `fake_lines` (stdout or TCP output, stdin or fifo input) and `fake_dump1090`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use num_complex::Complex;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use zeta_core::artefacts::ArtefactStore;
use zeta_core::bursts::BurstPolicy;
use zeta_core::modes::{ModeRegistry, ModeState, template};
use zeta_core::ops::AudioPolicy;
use zeta_core::port::{IqBlock, Tuning};
use zeta_core::stage::{Stage, StageContext, StageError, StageRegistry};
use zeta_core::stream::{Frame, Payload, StreamBus};
use zeta_core::types::{Hz, JobId, Provenance, SourceId, Span, StreamId, StreamKind, Timestamp};
use zeta_dsp::synth;
use zeta_ext::ExternalDecodeStage;
use zeta_ext::ModesHandle;

fn fake(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join(name)
}

/// A program row `id` running `program` with `args`, its input `format` at `rate_hz`
/// via `input_via`, its output via `output_via` read with `parser`.
#[allow(clippy::too_many_arguments)]
fn row(
    id: &str,
    program: &Path,
    args: &[&str],
    format: &str,
    rate_hz: u64,
    input_via: &str,
    output_via: &str,
    parser: &str,
    summary: &str,
    properties: Value,
) -> Value {
    let port = match output_via {
        "tcp" => json!("$port"),
        _ => Value::Null,
    };
    json!({
        "id": id,
        "name": format!("{id} test row"),
        "family": "general",
        "band": {"bandwidth_hz": 12500, "centers_hz": [], "min_hz": null},
        "modulation": [],
        "label": id.to_uppercase(),
        "protocol": id,
        "decoder": {
            "kind": "program",
            "programs": [program.display().to_string()],
            "args": args,
            "input": {"stream": "iq", "format": format, "rate_hz": rate_hz, "via": input_via},
            "output": {"via": output_via, "port": port, "parser": parser},
            "install": {"debian": "fake-dec", "url": "https://example.org/fake-dec"}
        },
        "event": {"schema": {"type": "object", "properties": properties}, "summary": summary},
        "identify": {"proof": "event", "min_events": 1, "dwell_ms": 1000, "min_span_ms": 1000, "quick": null},
        "catalogue": []
    })
}

fn json_row(id: &str, format: &str, via: &str, args: &[&str]) -> Value {
    row(
        id,
        &fake("fake_lines"),
        args,
        format,
        48_000,
        via,
        "stdout",
        "json_lines",
        "{text} #{n}",
        json!({"text": {"type": "string"}, "n": {"type": "integer"}}),
    )
}

/// `json_row` reading s16 audio at 48 kHz through an NBFM demod, under `container`.
fn audio_row(id: &str, container: &str) -> Value {
    let mut r = json_row(id, "s16", "stdin", &[]);
    r["decoder"]["input"] = json!({
        "stream": "audio", "format": "s16", "rate_hz": 48_000, "via": "stdin",
        "container": container
    });
    r["decoder"]["demod"] = json!({"kind": "nbfm", "deviation_hz": 5000, "audio_rate_hz": 48_000});
    r
}

/// The registry of the rows in a temp operator dir, validated against stages that
/// include `external_decode`; every test row must load ready.
fn registry(rows: &[Value]) -> ModeRegistry {
    let dir = tempfile::tempdir().unwrap();
    for r in rows {
        let id = r["id"].as_str().unwrap();
        std::fs::write(dir.path().join(format!("{id}.json")), r.to_string()).unwrap();
    }
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    stages.register(Arc::new(ExternalDecodeStage::deferred(
        ModesHandle::default(),
    )));
    let reg = ModeRegistry::load(&stages, Some(dir.path()));
    for r in rows {
        let m = reg.get(r["id"].as_str().unwrap()).unwrap();
        assert_eq!(m.state, ModeState::Ready, "{:?}", m.reason);
    }
    reg
}

fn prov() -> Provenance {
    Provenance {
        source: SourceId("s".into()),
        job: None,
        channel: None,
        span: Span {
            start_ns: Timestamp(5),
            end_ns: Timestamp(9),
        },
    }
}

fn iq_frame(iq: &[Complex<f32>], rate_hz: u64) -> Frame {
    Frame::new(
        StreamId::new(),
        prov(),
        Payload::Iq(IqBlock {
            t0: Timestamp(0),
            sample_rate_hz: Hz(rate_hz),
            center_hz: Hz(144_800_000),
            samples: iq.to_vec().into(),
        }),
    )
}

fn audio_frame(n: usize, rate_hz: u64) -> Frame {
    Frame::new(
        StreamId::new(),
        prov(),
        Payload::Audio {
            sample_rate_hz: Hz(rate_hz),
            channels: 1,
            samples: vec![0.25f32; n].into(),
        },
    )
}

struct Running {
    tx: broadcast::Sender<Frame>,
    rx_out: broadcast::Receiver<Frame>,
    /// The job's context, each note merged in at the top level (as the node does).
    context: Arc<Mutex<Value>>,
    /// Every note, in order.
    notes: Arc<Mutex<Vec<Value>>>,
    bus: Arc<StreamBus>,
    /// The packet output, when the stage was given one.
    packets: Option<StreamId>,
    /// The run's cancel token: cancelling it stops the run (as the node's stop does).
    cancel: CancellationToken,
    handle: tokio::task::JoinHandle<Result<(), StageError>>,
}

fn start(stage: ExternalDecodeStage, mode: &str) -> Running {
    start_with(stage, mode, false)
}

/// [`start`], with a packet output after the event output when `packets`.
fn start_with(stage: ExternalDecodeStage, mode: &str, packets: bool) -> Running {
    start_params(stage, json!({ "mode": mode }), packets)
}

/// [`start_with`] on the stage params `params`.
fn start_params(stage: ExternalDecodeStage, params: Value, packets: bool) -> Running {
    let bus = Arc::new(StreamBus::new(64));
    let out = bus.register(StreamKind::Event, prov());
    let rx_out = bus.subscribe(&out).unwrap();
    let packets = packets.then(|| bus.register(stage.outputs_for(&params)[1], prov()));
    let (tx, rx_in) = broadcast::channel(64);
    let context = Arc::new(Mutex::new(json!({})));
    let notes = Arc::new(Mutex::new(Vec::new()));
    let (c, n) = (context.clone(), notes.clone());
    let ctx = StageContext::new(SourceId("s".into())).with_note(Arc::new(move |v: Value| {
        let mut cx = c.lock().unwrap();
        for (k, x) in v.as_object().unwrap() {
            cx[k] = x.clone();
        }
        n.lock().unwrap().push(v);
    }));
    let outputs = std::iter::once(out).chain(packets.clone()).collect();
    let cancel = CancellationToken::new();
    let run_cancel = cancel.clone();
    let b = bus.clone();
    let handle = tokio::spawn(async move {
        stage
            .run(params, vec![rx_in], outputs, b, run_cancel, ctx)
            .await
    });
    Running {
        tx,
        rx_out,
        context,
        notes,
        bus,
        packets,
        cancel,
        handle,
    }
}

async fn next_event(rx: &mut broadcast::Receiver<Frame>, secs: u64) -> Option<Value> {
    match tokio::time::timeout(Duration::from_secs(secs), rx.recv()).await {
        Ok(Ok(f)) => match f.payload {
            Payload::Event(v) => Some(v),
            other => panic!("expected an event, got {:?}", other.kind()),
        },
        _ => None,
    }
}

async fn result_within(
    h: tokio::task::JoinHandle<Result<(), StageError>>,
    secs: u64,
) -> Result<(), StageError> {
    tokio::time::timeout(Duration::from_secs(secs), h)
        .await
        .expect("stage ended in time")
        .unwrap()
}

fn tone(n: usize) -> Vec<Complex<f32>> {
    vec![Complex::new(0.5, -0.5); n]
}

fn send(tx: &broadcast::Sender<Frame>, frames: usize, samples: usize, rate_hz: u64) {
    for _ in 0..frames {
        tx.send(iq_frame(&tone(samples), rate_hz)).unwrap();
    }
}

#[tokio::test]
async fn json_lines_rows_publish_enveloped_events() {
    let reg = registry(&[json_row("fake_json", "cs16", "stdin", &[])]);
    let stage = ExternalDecodeStage::new(Arc::new(reg))
        .with_env([("FAKE_LINES", r#"{"text":"hello","n":7}"#)]);
    let mut r = start(stage, "fake_json");
    send(&r.tx, 4, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["protocol"], "fake_json", "{v}");
    assert_eq!(v["summary"], "hello #7", "{v}");
    assert_eq!(v["t_ns"], 5, "{v}");
    assert_eq!(v["text"], "hello");
    assert_eq!(v["n"], 7);
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    assert!(next_event(&mut r.rx_out, 0).await.is_none());
}

/// An argument naming `$opt.<name>` the run's `options` left unresolved (a graph a
/// route without the node's resolution stored whole): the run fails naming the token,
/// rather than hand the program the token itself. The last guard.
#[tokio::test]
async fn an_unresolved_option_token_fails_the_run() {
    let mut r = json_row("fake_opt", "cs16", "stdin", &["--gain", "$opt.gain"]);
    r["decoder"]["options"] = json!({"gain": {"default": "mid", "values": ["low", "mid", "high"]}});
    let reg = registry(&[r]);
    let stage =
        ExternalDecodeStage::new(Arc::new(reg)).with_env([("FAKE_LINES", r#"{"text":"{argv}"}"#)]);
    let r = start_params(stage, json!({"mode": "fake_opt", "options": {}}), false);
    send(&r.tx, 4, 480, 48_000);
    let e = result_within(r.handle, 30).await.unwrap_err();
    assert!(
        e.to_string().contains("unresolved option token $opt.gain"),
        "{e}"
    );
}

/// `json_row` with the program's output mapped through `fields` (`missing` the row's
/// output names, or none for the default): only the mapped fields reach the event, a
/// field the line leaves out read per that setting.
fn omitted_row(id: &str, missing: Value) -> Value {
    let mut r = row(
        id,
        &fake("fake_lines"),
        &[],
        "cs16",
        48_000,
        "stdin",
        "stdout",
        "json_lines",
        "{text}",
        json!({"text": {"type": "string"}, "left": {"type": ["string", "null"]}}),
    );
    r["decoder"]["output"]["fields"] = json!({"text": "/text", "left": "/left"});
    if !missing.is_null() {
        r["decoder"]["output"]["missing"] = missing;
    }
    r
}

/// A mapped field the program leaves out of its line is out of the event, the default:
/// nothing but the line's own fields are published, so an event of a block that sets no
/// `missing` keeps only what the program gave.
#[tokio::test]
async fn a_mapped_field_a_line_leaves_out_is_absent_by_default() {
    let reg = registry(&[omitted_row("fake_absent", Value::Null)]);
    let stage =
        ExternalDecodeStage::new(Arc::new(reg)).with_env([("FAKE_LINES", r#"{"text":"hello"}"#)]);
    let mut r = start(stage, "fake_absent");
    send(&r.tx, 4, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["text"], "hello", "{v}");
    assert_eq!(v.get("left"), None, "an unmapped field is absent, not null");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// The same row with `missing: "null"`: every mapped field the line leaves out reads
/// `null`, so the event lists them all, as the built-in decoder's do.
#[tokio::test]
async fn a_mapped_field_a_line_leaves_out_reads_null_when_the_output_asks() {
    let reg = registry(&[omitted_row("fake_null", json!("null"))]);
    let stage =
        ExternalDecodeStage::new(Arc::new(reg)).with_env([("FAKE_LINES", r#"{"text":"hello"}"#)]);
    let mut r = start(stage, "fake_null");
    send(&r.tx, 4, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["text"], "hello", "{v}");
    assert_eq!(v.get("left"), Some(&Value::Null), "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// Set in the re-run of this test binary that carries the secrets in its environment.
const LEAK_CHILD: &str = "ZETA_EXTERNAL_ENV_LEAK_CHILD";
/// The variables of ours a program must never see.
const SECRETS: [&str; 3] = ["ZETA_SECRET", "ZETA_NODE_SECRET_X", "ZETA_KIWI_PASSWORD_Y"];

/// The program runs with the cleared environment: secrets in the node's own environment
/// never reach it, `PATH` and `PYTHONUNBUFFERED` do. The secrets are put in the parent's
/// environment by re-running this one test in a child process that has them (no
/// `set_var` in a threaded test binary).
#[tokio::test]
async fn the_child_sees_only_the_pass_through_environment() {
    if std::env::var_os(LEAK_CHILD).is_none() {
        let exe = std::env::current_exe().unwrap();
        let mut cmd = std::process::Command::new(exe);
        cmd.args([
            "--exact",
            "the_child_sees_only_the_pass_through_environment",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(LEAK_CHILD, "1");
        for s in SECRETS {
            cmd.env(s, "hunter2");
        }
        let out = cmd.output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{text}\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains("1 passed"), "{text}");
        return;
    }
    for s in SECRETS {
        assert_eq!(std::env::var(s).as_deref(), Ok("hunter2"), "{s} set");
    }
    let reg = registry(&[json_row("fake_env", "cs16", "stdin", &[])]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([("FAKE_PRINT_ENV", "1")]);
    let mut r = start(stage, "fake_env");
    send(&r.tx, 4, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    let names: Vec<&str> = v["text"].as_str().unwrap().split(' ').collect();
    for s in SECRETS {
        assert!(!names.contains(&s), "{s} reached the program: {names:?}");
    }
    assert!(!names.iter().any(|n| n.starts_with("ZETA_")), "{names:?}");
    assert!(names.contains(&"PATH"), "{names:?}");
    assert!(names.contains(&"PYTHONUNBUFFERED"), "{names:?}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

#[tokio::test]
async fn unparsable_lines_are_counted_not_fatal() {
    let reg = registry(&[json_row("fake_json", "cs16", "stdin", &[])]);
    let stage = ExternalDecodeStage::new(Arc::new(reg))
        .with_env([("FAKE_LINES", "this is not json\n{\"text\":\"ok\",\"n\":1}")]);
    let mut r = start(stage, "fake_json");
    send(&r.tx, 4, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["summary"], "ok #1");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    assert!(next_event(&mut r.rx_out, 0).await.is_none());
    let cx = r.context.lock().unwrap().clone();
    assert_eq!(cx["external"]["unparsed"], 1, "{cx}");
    assert!(cx.get("input").is_none(), "no frame lost, no note: {cx}");
}

/// An IQ frame of `samples` at 48 kHz whose span starts at `start_ns`.
fn spanned_frame(start_ns: u64, samples: usize) -> Frame {
    let mut p = prov();
    p.span = Span {
        start_ns: Timestamp(start_ns),
        end_ns: Timestamp(start_ns + samples as u64 * 1_000_000_000 / 48_000),
    };
    Frame::new(
        StreamId::new(),
        p,
        Payload::Iq(IqBlock {
            t0: Timestamp(start_ns),
            sample_rate_hz: Hz(48_000),
            center_hz: Hz(144_800_000),
            samples: tone(samples).into(),
        }),
    )
}

/// Poll until `f` holds, for 10 s.
async fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = tokio::time::Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(tokio::time::Instant::now() < end, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Whether the process `pid` is still running, as `/proc` says: killed outright it
/// is gone, a reaped finisher leaves only a zombie, and both count as gone.
fn alive(pid: u64) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    // The comm field may hold spaces and parens; the state follows the last ')'.
    stat.rsplit_once(')')
        .is_some_and(|(_, rest)| !rest.starts_with(" Z"))
}

/// A program that stops reading (certain, by its gate file) while frames of different
/// lengths pile up behind it: the frames the input drops are counted in the job's
/// context, their time from the gap in the frames' own spans.
#[tokio::test]
async fn a_programs_lost_input_is_counted_in_the_jobs_context() {
    let dir = tempfile::tempdir().unwrap();
    let gate = dir.path().join("gate");
    let reg = registry(&[json_row(
        "fake_slow",
        "cs16",
        "stdin",
        &["--gate", gate.to_str().unwrap()],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_LINES", r#"{"text":"up","n":1}"#),
        ("FAKE_AFTER_BYTES", "1"),
    ]);
    let mut r = start(stage, "fake_slow");
    // One frame, read by the program, which then reads no more until the gate opens.
    r.tx.send(spanned_frame(1_000_000_000, 480)).unwrap();
    next_event(&mut r.rx_out, 10).await.expect("an event");
    // Frames of 10, 20 and 30 ms, one after another, more than the input holds (64), sent
    // at once: the first of them are dropped.
    let mut at = 1_010_000_000u64;
    let mut spans = Vec::new();
    for i in 0..100 {
        let samples = 480 * (1 + i % 3);
        spans.push((at, samples));
        r.tx.send(spanned_frame(at, samples)).unwrap();
        at += samples as u64 * 1_000_000_000 / 48_000;
    }
    until("the loss is noted", || {
        r.context.lock().unwrap().get("input").is_some()
    })
    .await;
    // The feed took the 64 newest frames: the first 36 were lost, the time from the
    // first frame's end to the next one's start.
    let lost = &spans[..36];
    let ms: u64 = lost.iter().map(|(_, n)| *n as u64 * 1000 / 48_000).sum();
    let cx = r.context.lock().unwrap().clone();
    assert_eq!(cx["input"]["skipped_frames"], 36, "{cx}");
    assert_eq!(cx["input"]["skipped_ms"], ms, "{cx}");
    assert_eq!(cx["input"]["last_skip_ns"], spans[36].0, "{cx}");
    // A second burst while the program still reads nothing: 100 frames sent at once, past
    // the input's 64, so more are lost. Their note is held back by the once-a-second limit
    // when it comes inside the second, as it does unless the host is very slow.
    for _ in 0..100 {
        r.tx.send(spanned_frame(at, 480)).unwrap();
        at += 10_000_000;
    }
    // The program reads again and the run keeps up: the next frames through note the
    // whole count once the second is up, while the run goes on.
    std::fs::write(&gate, "").unwrap();
    let skipped = || r.context.lock().unwrap()["input"]["skipped_frames"].as_u64();
    let end = tokio::time::Instant::now() + Duration::from_secs(10);
    while skipped() == Some(36) {
        assert!(
            tokio::time::Instant::now() < end,
            "the second loss was not noted while the run kept up"
        );
        r.tx.send(spanned_frame(at, 480)).unwrap();
        at += 10_000_000;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let total = skipped().unwrap();
    assert!(total > 36, "{total}");
    // The run ends: the counts stay, as noted or above.
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    let cx = r.context.lock().unwrap().clone();
    assert!(skipped().is_some_and(|n| n >= total), "{cx}");
}

/// A run whose task is aborted, as the node abandons a stage that ignores its cancel past
/// the stop's bound, kills its program: here one stalled on its input (by its gate file),
/// which would never end by itself.
#[tokio::test]
async fn an_aborted_run_kills_its_program() {
    let dir = tempfile::tempdir().unwrap();
    let gate = dir.path().join("gate");
    let reg = registry(&[json_row(
        "fake_stalled",
        "cs16",
        "stdin",
        &["--gate", gate.to_str().unwrap()],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_LINES", r#"{"text":"{pid}","n":1}"#),
        ("FAKE_AFTER_BYTES", "1"),
    ]);
    let mut r = start(stage, "fake_stalled");
    r.tx.send(spanned_frame(1_000_000_000, 480)).unwrap();
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    let pid = v["text"].as_str().unwrap().to_owned();
    let proc_dir = format!("/proc/{pid}");
    assert!(Path::new(&proc_dir).exists(), "{pid} is not running");
    r.handle.abort();
    let end = tokio::time::timeout(Duration::from_secs(10), r.handle)
        .await
        .expect("the aborted task ends");
    assert!(end.is_err_and(|e| e.is_cancelled()));
    // Killed and reaped.
    until("the program is gone", || !Path::new(&proc_dir).exists()).await;
}

#[tokio::test]
async fn tcp_output_rows_connect_and_parse() {
    let sbs = row(
        "fake_adsb",
        &fake("fake_dump1090"),
        &["--net-sbs-port", "$port"],
        "cs16",
        2_400_000,
        "stdin",
        "tcp",
        "sbs",
        "{icao} {callsign?}",
        json!({"icao": {"type": "string"}, "callsign": {"type": ["string", "null"]}}),
    );
    let reg = registry(&[sbs]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([(
        "FAKE_SBS_LINE",
        "MSG,1,1,1,ABCDEF,1,2026/10/20,12:00:00.000,2026/10/20,12:00:00.000,ZETA1   ,,,,,,,,,,,0\r",
    )]);
    let mut r = start(stage, "fake_adsb");
    send(&r.tx, 4, 4_800, 2_400_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["protocol"], "fake_adsb");
    assert_eq!(v["icao"], "ABCDEF");
    assert_eq!(v["callsign"], "ZETA1");
    assert_eq!(v["summary"], "ABCDEF ZETA1");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

#[tokio::test]
async fn child_exit_fails_the_stage_naming_the_mode() {
    let reg = registry(&[json_row("fake_json", "cs16", "stdin", &[])]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_LINES", r#"{"text":"bye","n":0}"#),
        ("FAKE_EXIT_AFTER", "1"),
    ]);
    let r = start(stage, "fake_json");
    send(&r.tx, 4, 480, 48_000);
    // 30 s: under a full workspace run the fake child can take its time to start and exit.
    match result_within(r.handle, 30).await {
        Err(StageError::Failed(m)) => {
            assert!(m.starts_with("fake_json: "), "{m}");
            assert!(m.contains("exited with 3"), "{m}");
            assert!(m.contains("fake_lines: sent lines"), "stderr tail in {m}");
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    drop(r.tx);
}

/// `cu8` input: each sample is `(x + 1) * 127.5` in a byte, so 0.5 / -0.5 is BF 40, and
/// 480 samples are 960 bytes (as cs16 they would be 1 920).
#[tokio::test]
async fn cu8_input_is_converted() {
    let reg = registry(&[json_row("fake_cu8", "cu8", "stdin", &[])]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_LINES", r#"{"text":"{head}","n":{bytes}}"#),
        ("FAKE_AFTER_BYTES", "960"),
    ]);
    let mut r = start(stage, "fake_cu8");
    send(&r.tx, 1, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["text"], "bf40bf40bf40bf40", "{v}");
    assert_eq!(v["n"], 960, "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// `input.gain`: a fixed gain scales the samples before the conversion, whatever the
/// format: full scale is where the conversion clamps, and a component over it after the
/// gain is a clip, counted for the job's context. `{head}` prints the first eight input
/// bytes, so the scaled samples reach the program.
#[tokio::test]
async fn a_rows_input_gain_scales_its_programs_samples() {
    let mut r = json_row("fake_gain", "cs16", "stdin", &[]);
    // ×2: (0.3, -0.7) and (0.6, 0.3) both have a component over 1 after the gain.
    r["decoder"]["input"]["gain"] = json!({"db": 20.0 * (2.0f64).log10()});
    let reg = registry(&[r]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_LINES", r#"{"text":"{head}","n":1}"#),
        ("FAKE_AFTER_BYTES", "1"),
    ]);
    let mut r = start(stage, "fake_gain");
    r.tx.send(iq_frame(
        &[Complex::new(0.3, -0.7), Complex::new(0.6, 0.3)],
        48_000,
    ))
    .unwrap();
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    // cs16 little-endian: 0.6 → 19 660 (0x4ccc), -1.4 clamps to -32 768, 1.2 clamps
    // to 32 767.
    assert_eq!(v["text"], "cc4c0080ff7fcc4c", "{v}");
    // The job's context gains `external.gain`: the gain in force, the samples over full
    // scale after it, and the input's own level (before the gain).
    let expected_level = ([
        Complex::<f32>::new(0.3, -0.7),
        Complex::<f32>::new(0.6, 0.3),
    ])
    .iter()
    .map(|s| s.re as f64 * s.re as f64 + s.im as f64 * s.im as f64)
    .sum::<f64>();
    let expected_level = 10.0 * (expected_level / 2.0).log10();
    until("the gain noted", || {
        r.context
            .lock()
            .unwrap()
            .get("external")
            .is_some_and(|e| e.get("gain").is_some())
    })
    .await;
    let cx = r.context.lock().unwrap().clone();
    let g = &cx["external"]["gain"];
    assert_eq!(g["db"], 20.0 * (2.0f64).log10(), "{cx}");
    assert_eq!(g["clipped"], 2, "{cx}");
    assert_eq!(g["level_dbfs"], expected_level, "{cx}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// `input.gain`: an AGC holds the input's level at its target, its gain noted beside the
/// level it measures.
#[tokio::test]
async fn a_rows_input_agc_holds_its_level_at_the_target() {
    let mut r = json_row("fake_agc", "cs16", "stdin", &[]);
    r["decoder"]["input"]["gain"] =
        json!({"agc": {"target_dbfs": -20.0, "attack_ms": 1, "release_ms": 1}});
    let reg = registry(&[r]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_LINES", r#"{"text":"up","n":1}"#),
        ("FAKE_AFTER_BYTES", "1"),
    ]);
    let mut r = start(stage, "fake_agc");
    // The tone sits at -3.01 dBFS, so the gain that holds it at -20 dBFS is -16.99 dB.
    send(&r.tx, 2, 480, 48_000);
    assert!(next_event(&mut r.rx_out, 10).await.is_some(), "an event");
    until("the agc's gain noted", || {
        r.context
            .lock()
            .unwrap()
            .get("external")
            .is_some_and(|e| e.get("gain").is_some())
    })
    .await;
    let cx = r.context.lock().unwrap().clone();
    let g = &cx["external"]["gain"];
    // The tone is `tone()`'s (0.5, -0.5): its level is -3.01 dBFS, the gain that holds it
    // at -20 dBFS -16.99 dB (the attack is 1 ms, one tenth of a block).
    assert!((g["db"].as_f64().unwrap() + 17.0).abs() < 0.5, "{cx}");
    assert_eq!(g["clipped"], 0, "{cx}");
    assert_eq!(g["level_dbfs"], 10.0 * 0.5f64.log10(), "{cx}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// `input.gain`'s clips are counted on the samples the program receives — after the
/// gain, the downmix and the resample — not on the input's: a stereo frame whose
/// channels cancel in the mono mix clips nothing, however loud they are.
#[tokio::test]
async fn a_rows_input_gain_clips_what_the_program_receives_not_the_input() {
    let mut r = json_row("fake_clip", "s16", "stdin", &[]);
    r["decoder"]["input"] = json!({
        "stream": "audio", "format": "s16", "rate_hz": 48_000, "via": "stdin",
        "gain": {"db": 20.0 * (2.0f64).log10()}
    });
    r["decoder"]["demod"] = json!({"kind": "nbfm", "deviation_hz": 5000, "audio_rate_hz": 48_000});
    let reg = registry(&[r]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_LINES", r#"{"text":"up","n":1}"#),
        ("FAKE_AFTER_BYTES", "1"),
    ]);
    let mut r = start(stage, "fake_clip");
    // A stereo pair (0.75, -0.75) gained ×2 is (1.5, -1.5), its mono mix 0.0: the
    // program receives silence, so nothing clips.
    r.tx.send(Frame::new(
        StreamId::new(),
        prov(),
        Payload::Audio {
            sample_rate_hz: Hz(48_000),
            channels: 2,
            samples: vec![0.75, -0.75].into(),
        },
    ))
    .unwrap();
    assert!(next_event(&mut r.rx_out, 10).await.is_some(), "an event");
    until("the gain noted", || {
        r.context
            .lock()
            .unwrap()
            .get("external")
            .is_some_and(|e| e.get("gain").is_some())
    })
    .await;
    let cx = r.context.lock().unwrap().clone();
    assert_eq!(cx["external"]["gain"]["clipped"], 0, "{cx}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// [`a_rows_input_gain_clips_what_the_program_receives_not_the_input`]'s other half: a
/// block resampled down to the program's rate clips only the samples that come out of
/// the resampler, not the input's count.
#[tokio::test]
async fn a_rows_input_gain_clips_the_resampled_samples_the_program_receives() {
    let mut r = json_row("fake_rs", "s16", "stdin", &[]);
    r["decoder"]["input"] = json!({
        "stream": "audio", "format": "s16", "rate_hz": 24_000, "via": "stdin",
        "gain": {"db": 20.0 * (2.0f64).log10()}
    });
    r["decoder"]["demod"] = json!({"kind": "nbfm", "deviation_hz": 5000, "audio_rate_hz": 48_000});
    let reg = registry(&[r]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_LINES", r#"{"text":"up","n":1}"#),
        ("FAKE_AFTER_BYTES", "1"),
    ]);
    let mut r = start(stage, "fake_rs");
    // 4 800 mono samples at 48 kHz, all over full scale after the ×2 gain: resampled
    // to the program's 24 kHz they are some 2 400, and it is those that are counted.
    r.tx.send(Frame::new(
        StreamId::new(),
        prov(),
        Payload::Audio {
            sample_rate_hz: Hz(48_000),
            channels: 1,
            samples: vec![0.6f32; 4_800].into(),
        },
    ))
    .unwrap();
    assert!(next_event(&mut r.rx_out, 10).await.is_some(), "an event");
    until("the gain noted", || {
        r.context
            .lock()
            .unwrap()
            .get("external")
            .is_some_and(|e| e.get("gain").is_some())
    })
    .await;
    let cx = r.context.lock().unwrap().clone();
    let clipped = cx["external"]["gain"]["clipped"]
        .as_u64()
        .unwrap_or_default();
    assert!(
        (2_300..=2_400).contains(&clipped),
        "the output samples, not the input's 4 800: {cx}"
    );
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// `via: fifo`: the input goes to a named pipe the program is given as `$fifo`, in a
/// directory of the run's own under the stage's run directory (made when missing),
/// removed when the run ends.
#[tokio::test]
async fn fifo_input_is_fed() {
    let reg = Arc::new(registry(&[json_row(
        "fake_fifo",
        "cs8",
        "fifo",
        &["--in", "$fifo"],
    )]));
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("state").join("run");
    let stage = ExternalDecodeStage::new(reg.clone())
        .with_run_dir(&run_dir)
        .with_env([
            (
                "FAKE_LINES",
                r#"{"text":"{head}","n":{bytes},"path":"{in}"}"#,
            ),
            ("FAKE_AFTER_BYTES", "960"),
        ]);
    let mut r = start(stage, "fake_fifo");
    send(&r.tx, 1, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    // cs8: 0.5 * 127 rounds to 64 (0x40), -0.5 to -64 (0xc0).
    assert_eq!(v["text"], "40c040c040c040c0", "{v}");
    assert_eq!(v["n"], 960, "{v}");
    let fifo = PathBuf::from(v["path"].as_str().unwrap());
    assert!(
        fifo.starts_with(&run_dir),
        "{} not under {}",
        fifo.display(),
        run_dir.display()
    );
    // The run directory and the run's own subdirectory are private to the node's user.
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&run_dir), 0o700, "run dir");
    assert_eq!(mode(fifo.parent().unwrap()), 0o700, "run's subdirectory");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    assert_eq!(
        std::fs::read_dir(&run_dir).unwrap().count(),
        0,
        "fifo dir left behind"
    );

    // Without a run directory a fifo row fails naming the mode, never guessing a place.
    let r = start(ExternalDecodeStage::new(reg), "fake_fifo");
    match result_within(r.handle, 5).await {
        Err(StageError::Failed(m)) => {
            assert_eq!(m, "fake_fifo: fifo input needs a run directory")
        }
        other => panic!("expected Failed, got {other:?}"),
    }
}

#[tokio::test]
async fn an_unavailable_row_fails_naming_the_handler_and_suggestion() {
    let mut reg = registry(&[json_row("fake_json", "cs16", "stdin", &[])]);
    let reason =
        "fake-dec: missing (apt install fake-dec; https://example.org/fake-dec) — modes: fake_json";
    reg.set_program("fake_json", None, Some(reason.into()));
    let r = start(ExternalDecodeStage::new(Arc::new(reg)), "fake_json");
    match result_within(r.handle, 5).await {
        Err(StageError::Failed(m)) => {
            assert_eq!(m, format!("fake_json: {reason}"));
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    // An unknown id, and a stage whose registry was never filled.
    let reg = registry(&[]);
    let r = start(ExternalDecodeStage::new(Arc::new(reg)), "nope");
    match result_within(r.handle, 5).await {
        Err(StageError::Failed(m)) => assert_eq!(m, "external_decode: unknown mode nope"),
        other => panic!("expected Failed, got {other:?}"),
    }
    let r = start(
        ExternalDecodeStage::deferred(ModesHandle::default()),
        "fake_json",
    );
    match result_within(r.handle, 5).await {
        Err(StageError::Failed(m)) => assert_eq!(m, "external_decode: no mode registry"),
        other => panic!("expected Failed, got {other:?}"),
    }
}

/// The greeting's bytes: `RTL0`, then an R820T tuner and 29 gains, each a big-endian
/// word the way `htonl` writes it (another order would name a tuner of 83886080).
fn greeting_bytes() -> [u8; 12] {
    let mut g = [0u8; 12];
    g[..4].copy_from_slice(b"RTL0");
    g[4..8].copy_from_slice(&5u32.to_be_bytes());
    g[8..12].copy_from_slice(&29u32.to_be_bytes());
    g
}

/// A `via: rtl_tcp` row: the node listens on a free loopback port before the program
/// starts, sends the 12-byte rtl_tcp greeting (`RTL0`, a tuner type, a gain count),
/// then the band's IQ as `cu8` at the row's rate. One client, the first to connect.
fn rtl_row(id: &str, args: &[&str]) -> Value {
    row(
        id,
        &fake("fake_rtl_client"),
        args,
        "cu8",
        48_000,
        "rtl_tcp",
        "stdout",
        "json_lines",
        "{port} #{bytes}",
        json!({
            "port": {"type": "integer"},
            "pid": {"type": "integer"},
            "greeting_hex": {"type": "string"},
            "bytes": {"type": "integer"},
            "head_hex": {"type": "string"},
            "peek_hex": {"type": "string"},
            "second_refused": {"type": ["boolean", "null"]}
        }),
    )
}

/// The ramp the rtl_tcp tests send: every block of 256 samples is `I = Q = -1 + 2i/255`,
/// so its `cu8` bytes are the ramp `i, i` (each sample two bytes, the ramp's head first).
fn ramp(n: usize) -> Vec<Complex<f32>> {
    (0..n)
        .map(|i| {
            let x = -1.0 + 2.0 * ((i % 256) as f32 / 255.0);
            Complex::new(x, x)
        })
        .collect()
}

/// Send `frames` frames of `ramp(samples)` at `rate_hz`: a rate the row's own resampler
/// turns into the rate the client is served. Return the ramp's head for the row's head.
fn send_ramp(tx: &broadcast::Sender<Frame>, frames: usize, samples: usize, rate_hz: u64) -> String {
    let iq = ramp(samples);
    let head: Vec<u8> = iq
        .iter()
        .take(8)
        .flat_map(|s| {
            [
                ((s.re + 1.0) * 127.5).round().clamp(0.0, 255.0) as u8,
                ((s.im + 1.0) * 127.5).round().clamp(0.0, 255.0) as u8,
            ]
        })
        .collect();
    for _ in 0..frames {
        tx.send(iq_frame(&iq, rate_hz)).unwrap();
    }
    head.iter().map(|b| format!("{b:02x}")).collect()
}

/// A `via: rtl_tcp` row's client sees the greeting (`RTL0`, an R820T tuner, 29 gains,
/// each word big-endian the way `htonl` writes it) and the band's IQ as `cu8` at the
/// row's rate: an input at another rate is resampled to it, so its IQ after the
/// requests is still at `delivered_hz`. Its set-frequency and set-rate commands are
/// sent twice and ignored, each noted once, and the context shows all three rates: the
/// band the lease gave the job, the rate the bridge writes and the rate the client
/// asked for, with both requests under `ignored`. One client, the first to connect: a
/// second is refused.
#[tokio::test]
async fn rtl_tcp_serves_the_bands_iq_and_ignores_the_clients_commands() {
    let reg = registry(&[rtl_row(
        "fake_rtl",
        &[
            "--port",
            "$iq_port",
            "--retune",
            "433920000",
            "--rate",
            "2500000",
            "--second",
            "--read-to-eof",
            "--peek",
            "4800",
        ],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start_params(
        stage,
        json!({"mode": "fake_rtl", "bandwidth_hz": 12500}),
        false,
    );
    // Fifteen frames of 480 samples at 96 kHz, resampled to the row's 48 kHz: 240
    // samples a frame, 480 bytes each — 7200 bytes in all, its requests long past
    // the first 4800.
    send_ramp(&r.tx, 15, 480, 96_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("the port line");
    let port = v["port"].as_u64().unwrap();
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("the greeting line");
    assert_eq!(v["greeting_hex"], "52544c30000000050000001d", "{v}");
    // The client reads its IQ to its end, as rtl_433 does; the end of the input is
    // that close, and the client exits 3 on it.
    drop(r.tx);
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("the report line");
    assert_eq!(v["port"], port, "{v}");
    assert_eq!(v["bytes"], 7200, "{v}");
    assert_eq!(v["second_refused"], true, "{v}");
    // The IQ after its requests, far past the first 4800 bytes, is still the
    // resampled 48 kHz ramp: a bypassed resample would serve another stream.
    // Bytes 4800..4816 of the served stream, a fixed slice of the resampled ramp.
    assert_eq!(v["peek_hex"], "c1c1c3c3c5c5c7c7c9c9cccccccccfcf", "{v}");
    assert!(
        matches!(result_within(r.handle, 10).await, Ok(())),
        "an exit 3 on the bridge's close is the run's normal end"
    );
    let cx = r.context.lock().unwrap().clone();
    assert_eq!(
        cx["external"]["rtl_tcp"],
        json!({
            "leased_hz": 12500,
            "delivered_hz": 48000,
            "requested_hz": 2500000,
            "requested_center_hz": 433920000,
            "ignored": ["frequency", "rate"],
        }),
        "{cx}"
    );
}

/// A replay through the bridge ends cleanly even though the client exits non-zero:
/// the bridge closes its socket at the input's end, and a real rtl_tcp client reads
/// that close as an error (rtl_433 exits 3). For `via: rtl_tcp`, that exit is the
/// run's normal end, whatever its status.
#[tokio::test]
async fn rtl_tcp_a_replay_ending_ends_the_job_cleanly() {
    let reg = registry(&[rtl_row(
        "fake_rtl_replay",
        &["--port", "$iq_port", "--read-to-eof"],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start(stage, "fake_rtl_replay");
    send_ramp(&r.tx, 3, 480, 48_000);
    next_event(&mut r.rx_out, 10).await.expect("the port line");
    next_event(&mut r.rx_out, 10)
        .await
        .expect("the greeting line");
    // The replay finishes: the feed closes the bridge, the client reads its EOF and
    // exits 3, and none of that fails the job.
    drop(r.tx);
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("the report line");
    assert_eq!(v["bytes"], 2880, "{v}");
    assert!(
        matches!(result_within(r.handle, 10).await, Ok(())),
        "the client's exit 3 on the bridge's close failed the replay"
    );
}

/// An exit while the input is still flowing is not the bridge's end: it stays a
/// failure, whatever status the client exits with.
#[tokio::test]
async fn rtl_tcp_an_exit_while_the_input_flows_stays_a_failure() {
    let reg = registry(&[rtl_row(
        "fake_rtl_early",
        &["--port", "$iq_port", "--read", "960", "--exit", "3"],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let r = start(stage, "fake_rtl_early");
    // The input stays open: the source has not ended.
    send_ramp(&r.tx, 3, 480, 48_000);
    match result_within(r.handle, 10).await {
        Err(StageError::Failed(m)) => {
            assert!(m.contains("exited with 3"), "{m}");
        }
        other => panic!("an early exit did not fail the run: {other:?}"),
    }
    drop(r.tx);
}

/// A request that names what is already delivered (the client's own frequency, the
/// centre it is already on) is recorded, not ignored.
#[tokio::test]
async fn rtl_tcp_notes_a_matching_request_without_ignoring_it() {
    let reg = registry(&[rtl_row(
        "fake_rtl_same",
        &[
            "--port",
            "$iq_port",
            "--retune",
            "144800000",
            "--read",
            "960",
        ],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start(stage, "fake_rtl_same");
    let head = send_ramp(&r.tx, 1, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("the port line");
    let port = v["port"].as_u64().unwrap();
    next_event(&mut r.rx_out, 10)
        .await
        .expect("the greeting line");
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("the report line");
    assert_eq!(v["port"], port, "{v}");
    assert_eq!(v["head_hex"], head, "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    let cx = r.context.lock().unwrap().clone();
    assert_eq!(
        cx["external"]["rtl_tcp"],
        json!({
            "leased_hz": 0,
            "delivered_hz": 48000,
            "requested_hz": null,
            "requested_center_hz": 144800000,
            "ignored": [],
        }),
        "{cx}"
    );
}

/// A program that has not connected within 10 s fails the job with the reason.
#[tokio::test]
async fn rtl_tcp_needs_a_client_within_ten_seconds() {
    let reg = registry(&[rtl_row(
        "fake_rtl_never",
        &["--port", "$iq_port", "--connect-after", "600"],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let r = start(stage, "fake_rtl_never");
    send_ramp(&r.tx, 1, 480, 48_000);
    match result_within(r.handle, 15).await {
        Err(StageError::Failed(m)) => {
            assert_eq!(
                m,
                "fake_rtl_never: the program never connected to its IQ port"
            )
        }
        other => panic!("expected Failed, got {other:?}"),
    }
}

/// A child late to its IQ opens its output port only after it has read some, and the
/// run waits: the output connect gives the IQ window its full 10 s, so a child that
/// connects for its IQ at 7 s and answers once it has read it succeeds.
#[tokio::test]
async fn rtl_tcp_a_child_late_to_its_iq_opens_its_output_port_after_it() {
    let mut rr = rtl_row(
        "fake_rtl_late_out",
        &[
            "--port",
            "$iq_port",
            "--connect-after",
            "7",
            "--read",
            "4800",
            "--answer-on",
            "$port",
        ],
    );
    rr["decoder"]["output"] = json!({"via": "tcp", "port": "$port", "parser": "json_lines"});
    let reg = registry(&[rr]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start(stage, "fake_rtl_late_out");
    send_ramp(&r.tx, 10, 480, 48_000);
    let mut report = None;
    for what in ["the port line", "the greeting line", "the report line"] {
        report = Some(next_event(&mut r.rx_out, 15).await.expect(what));
    }
    let v = report.unwrap();
    assert_eq!(v["bytes"], 4800, "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// A child that never connects for its IQ fails the run with that reason and not with
/// the output port's.
#[tokio::test]
async fn rtl_tcp_a_child_that_never_connects_for_its_iq_fails_with_the_iq_reason() {
    let mut rr = rtl_row(
        "fake_rtl_dead",
        &[
            "--port",
            "$iq_port",
            "--connect-after",
            "600",
            "--answer-on",
            "$port",
        ],
    );
    rr["decoder"]["output"] = json!({"via": "tcp", "port": "$port", "parser": "json_lines"});
    let reg = registry(&[rr]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let r = start(stage, "fake_rtl_dead");
    send_ramp(&r.tx, 1, 480, 48_000);
    match result_within(r.handle, 15).await {
        Err(StageError::Failed(m)) => {
            assert_eq!(
                m,
                "fake_rtl_dead: the program never connected to its IQ port"
            )
        }
        other => panic!("expected Failed, got {other:?}"),
    }
}

/// A client that disconnects ends the job as a program exit does.
#[tokio::test]
async fn rtl_tcp_a_client_that_disconnects_ends_the_job_as_a_program_exit() {
    let reg = registry(&[rtl_row(
        "fake_rtl_bye",
        &["--port", "$iq_port", "--read", "960", "--exit", "3"],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let r = start(stage, "fake_rtl_bye");
    send_ramp(&r.tx, 5, 480, 48_000);
    match result_within(r.handle, 10).await {
        Err(StageError::Failed(m)) => {
            assert!(m.starts_with("fake_rtl_bye: "), "{m}");
            assert!(m.contains("exited with 3"), "{m}");
        }
        other => panic!("expected Failed, got {other:?}"),
    }
}

/// A client that closes its socket and keeps running ends the job as a program exit
/// does: the run gives the child its exit grace, kills it and reaps it, and returns
/// within the stop bound.
#[tokio::test]
async fn rtl_tcp_a_client_that_closes_and_holds_ends_the_job_and_reaps_the_child() {
    let reg = registry(&[rtl_row(
        "fake_rtl_hold",
        &["--port", "$iq_port", "--read", "960", "--hold-open"],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start(stage, "fake_rtl_hold");
    send_ramp(&r.tx, 5, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("the port line");
    let pid = v["pid"].as_u64().unwrap();
    let at = tokio::time::Instant::now();
    assert!(
        matches!(result_within(r.handle, 8).await, Ok(())),
        "the run ends as a program exit does",
    );
    assert!(at.elapsed() < Duration::from_secs(7), "the stop bound");
    assert!(
        !Path::new(&format!("/proc/{pid}")).exists(),
        "the child is reaped"
    );
}

/// A client that alternates its rate does not rewrite the job's record per command:
/// its requests are kept in memory and written to the record at most once each
/// [`NOTE_EVERY`] window, the last state written when the run ends.
#[tokio::test]
async fn rtl_tcp_a_client_alternating_its_rate_does_not_rewrite_the_record_per_command() {
    let reg = registry(&[rtl_row(
        "fake_rtl_alt",
        &[
            "--port",
            "$iq_port",
            "--alternate",
            "2500000",
            "2400000",
            "50",
            "--read",
            "960",
        ],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start(stage, "fake_rtl_alt");
    send_ramp(&r.tx, 1, 480, 48_000);
    for what in ["the port line", "the greeting line", "the report line"] {
        next_event(&mut r.rx_out, 10).await.expect(what);
    }
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    let cx = r.context.lock().unwrap().clone();
    assert_eq!(
        cx["external"]["rtl_tcp"],
        json!({
            "leased_hz": 0,
            "delivered_hz": 48000,
            "requested_hz": 2400000,
            "requested_center_hz": null,
            "ignored": ["rate"],
        }),
        "{cx}"
    );
    let mut changes = 0;
    let mut last = None;
    for v in r.notes.lock().unwrap().iter() {
        let rtl = v["external"]["rtl_tcp"].clone();
        if !rtl.is_null() && last.as_ref() != Some(&rtl) {
            changes += 1;
            last = Some(rtl);
        }
    }
    assert!(
        changes <= 6,
        "{changes} rtl_tcp notes, one per command expected few: {:?}",
        r.notes.lock().unwrap()
    );
}

/// A stop before the client connects ends the job within the stop bound and closes
/// the port.
#[tokio::test]
async fn rtl_tcp_a_stop_before_the_client_connects_ends_the_run_and_closes_the_port() {
    let reg = registry(&[rtl_row(
        "fake_rtl_late",
        &["--port", "$iq_port", "--connect-after", "600"],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start(stage, "fake_rtl_late");
    send_ramp(&r.tx, 1, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("the port line");
    let port = v["port"].as_u64().unwrap() as u16;
    let at = tokio::time::Instant::now();
    r.cancel.cancel();
    assert!(matches!(
        result_within(r.handle, 5).await,
        Err(StageError::Cancelled)
    ));
    assert!(at.elapsed() < Duration::from_secs(5), "the stop bound");
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", port)).is_err(),
        "the port is closed",
    );
}

/// A stop while the client is connected and only sips at its IQ (it reads a little
/// after the greeting) ends the run within the stop bound. Frames go only after the
/// greeting, in paced batches: the client's small receive window fills, the bridge's
/// writes then press back, and the skips the input loses under that back-pressure rise
/// across two samples taken after the greeting. The port is closed inside the same
/// timed assertion.
#[tokio::test]
async fn rtl_tcp_a_stop_while_the_client_sleeps_ends_the_run_and_closes_the_port() {
    let reg = registry(&[rtl_row(
        "fake_rtl_zz",
        &[
            "--port",
            "$iq_port",
            "--read-slowly",
            "65536",
            "50",
            "--recv-buffer",
            "4096",
        ],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start(stage, "fake_rtl_zz");
    // One frame carries the greeting; the fake reads only the greeting, then sips.
    send_ramp(&r.tx, 1, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("the port line");
    let port = v["port"].as_u64().unwrap() as u16;
    next_event(&mut r.rx_out, 10)
        .await
        .expect("the greeting line: the client is connected and greeted");
    let skipped = || r.context.lock().unwrap()["input"]["skipped_frames"].as_u64();
    assert_eq!(
        skipped(),
        None,
        "nothing is lost before the greeting: no burst overflows the queue",
    );
    // Frames only now, in paced batches: the feed writes them to the client until its
    // socket is full, and only then does the input drop behind the back-pressure.
    let iq = ramp(4800);
    let send_batch = |r: &Running| {
        for _ in 0..16 {
            r.tx.send(iq_frame(&iq, 48_000)).unwrap();
        }
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while skipped().is_none_or(|n| n == 0) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the socket never filled: {:?}",
            r.context.lock().unwrap()
        );
        send_batch(&r);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let first = skipped().unwrap();
    // A second sample after the greeting: the count rises while the client sips on.
    while skipped().unwrap_or(0) <= first {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the skips did not rise past {first}: {:?}",
            r.context.lock().unwrap()
        );
        send_batch(&r);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let second = skipped().unwrap();
    assert!(
        second > first,
        "skips rise across the samples: {first} -> {second}"
    );
    let at = tokio::time::Instant::now();
    r.cancel.cancel();
    let ended = result_within(r.handle, 5).await;
    assert!(
        matches!(ended, Err(StageError::Cancelled))
            && std::net::TcpStream::connect(("127.0.0.1", port)).is_err()
            && at.elapsed() < Duration::from_secs(5),
        "cancelled: {ended:?}, skipped: {second}, at {:?}",
        at.elapsed(),
    );
}

/// A separate loopback client holding its socket open (an operator's own connection
/// to the port, or a program's) is closed when the job ends: the run stops and awaits
/// its feed and its command reader, so the socket is closed by the time it returns.
#[tokio::test]
async fn rtl_tcp_a_loopback_client_holding_its_socket_is_closed_when_the_job_ends() {
    let reg = registry(&[rtl_row(
        "fake_rtl_holds",
        &["--port", "$iq_port", "--connect-after", "600"],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start(stage, "fake_rtl_holds");
    send_ramp(&r.tx, 5, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("the port line");
    let port = v["port"].as_u64().unwrap() as u16;
    let mut held = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("the held connection");
    let mut greeting = [0u8; 12];
    held.read_exact(&mut greeting).await.unwrap();
    assert_eq!(greeting, greeting_bytes(), "the greeting");
    send_ramp(&r.tx, 5, 480, 48_000);
    let at = tokio::time::Instant::now();
    r.cancel.cancel();
    assert!(matches!(
        result_within(r.handle, 5).await,
        Err(StageError::Cancelled)
    ));
    assert!(at.elapsed() < Duration::from_secs(5), "the stop bound");
    let mut left = Vec::new();
    assert!(
        tokio::time::timeout(Duration::from_secs(2), held.read_to_end(&mut left))
            .await
            .is_ok(),
        "the held socket is closed",
    );
}

/// A forced abort of the stage future (a run dropped mid-flight) is the session's
/// own `Drop`: no reader or socket survives it — the held loopback client sees its
/// EOF, and the bridge's port is closed — and nothing runs after it.
#[tokio::test]
async fn rtl_tcp_a_forced_abort_of_the_stage_leaves_no_reader_or_socket() {
    let reg = registry(&[rtl_row(
        "fake_rtl_abort",
        &["--port", "$iq_port", "--connect-after", "600"],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start(stage, "fake_rtl_abort");
    send_ramp(&r.tx, 5, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("the port line");
    let port = v["port"].as_u64().unwrap() as u16;
    // The test's own socket is the bridge's one client, held open: a forced abort
    // of the stage drops the session (its reader, its socket) with it.
    let mut held = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("the held connection");
    let mut greeting = [0u8; 12];
    held.read_exact(&mut greeting).await.unwrap();
    assert_eq!(greeting, greeting_bytes(), "the greeting");
    r.handle.abort();
    // The forced abort is the stage's own cancellation, not a completed run.
    let joined = r.handle.await.expect_err("the join reports the abort");
    assert!(
        joined.is_cancelled(),
        "the join reports cancellation: {joined}"
    );
    // Whatever the abort left buffered is drained, then its EOF read cleanly: the
    // session's Drop aborted the reader and the accept, and closed the socket, so
    // the held client reads `Ok(0)` and no error.
    let mut buf = [0u8; 4096];
    let eof = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match held.read(&mut buf).await {
                Ok(0) => return,
                Ok(_) => {}
                Err(e) => panic!("the held client's read errored: {e}"),
            }
        }
    })
    .await;
    assert!(eof.is_ok(), "the held client reads its EOF");
    assert!(
        std::net::TcpStream::connect(("127.0.0.1", port)).is_err(),
        "the port is closed",
    );
}

/// A child that reads its IQ to EOF and only then opens its TCP output port sends its
/// final report: the run's own end of input is not the client going, so the output is
/// not replaced by an empty reader and the last line is published before the run ends
/// normally.
#[tokio::test]
async fn rtl_tcp_a_child_that_reads_its_iq_to_eof_then_opens_its_output_sends_its_report() {
    let mut rr = rtl_row(
        "fake_rtl_report",
        &[
            "--port",
            "$iq_port",
            "--read-to-eof",
            "--answer-on",
            "$port",
            "--hold-after-answer",
            "1",
        ],
    );
    rr["decoder"]["output"] = json!({"via": "tcp", "port": "$port", "parser": "json_lines"});
    let reg = registry(&[rr]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start(stage, "fake_rtl_report");
    send_ramp(&r.tx, 5, 480, 48_000);
    drop(r.tx);
    // The port and the greeting arrive only on the TCP output, opened after the child
    // has read the IQ to its EOF; the report follows them.
    let port = next_event(&mut r.rx_out, 10).await.expect("the port line");
    next_event(&mut r.rx_out, 10)
        .await
        .expect("the greeting line");
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("the final report line, after the IQ's EOF");
    assert_eq!(v["port"], port["port"], "{v}");
    assert_eq!(v["bytes"], 4800, "{v}");
    assert!(
        matches!(result_within(r.handle, 10).await, Ok(())),
        "the run ends normally",
    );
}

/// A child that reads its IQ to EOF, closes its command socket's write side, then
/// connects its output, writes its report and exits at once — no hold — still has that
/// report published: the output connect gives its in-flight attempt the grace after
/// `gone`, instead of substituting an empty reader, and the run ends `Ok`. The close
/// before the output makes the race deterministic.
#[tokio::test]
async fn rtl_tcp_a_child_that_exits_right_after_its_report_still_has_it_published() {
    let mut rr = rtl_row(
        "fake_rtl_report_now",
        &[
            "--port",
            "$iq_port",
            "--read-to-eof",
            "--half-close-before-answer",
            "--answer-on",
            "$port",
        ],
    );
    rr["decoder"]["output"] = json!({"via": "tcp", "port": "$port", "parser": "json_lines"});
    let reg = registry(&[rr]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start(stage, "fake_rtl_report_now");
    send_ramp(&r.tx, 5, 480, 48_000);
    drop(r.tx);
    let port = next_event(&mut r.rx_out, 10).await.expect("the port line");
    next_event(&mut r.rx_out, 10)
        .await
        .expect("the greeting line");
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("the final report line, after the child exited");
    assert_eq!(v["port"], port["port"], "{v}");
    assert_eq!(v["bytes"], 4800, "{v}");
    assert!(
        matches!(result_within(r.handle, 10).await, Ok(())),
        "the run ends normally",
    );
}

/// A child whose output port opens 700 ms after its command socket's write side
/// closed — across the short grace the output connect used to keep — still has its
/// report published: the connect keeps polling the one connector it began, the
/// connection the child accepts and writes on, rather than abandoning it for a second
/// socket. The run ends `Ok`.
#[tokio::test]
async fn rtl_tcp_a_report_that_opens_across_the_grace_still_reaches_its_connection() {
    let mut rr = rtl_row(
        "fake_rtl_report_late",
        &[
            "--port",
            "$iq_port",
            "--read-to-eof",
            "--half-close-before-answer",
            "--answer-delay",
            "700",
            "--answer-on",
            "$port",
        ],
    );
    rr["decoder"]["output"] = json!({"via": "tcp", "port": "$port", "parser": "json_lines"});
    let reg = registry(&[rr]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start(stage, "fake_rtl_report_late");
    send_ramp(&r.tx, 5, 480, 48_000);
    drop(r.tx);
    let port = next_event(&mut r.rx_out, 10).await.expect("the port line");
    next_event(&mut r.rx_out, 10)
        .await
        .expect("the greeting line");
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("the final report line, after the late output opened");
    assert_eq!(v["port"], port["port"], "{v}");
    assert_eq!(v["bytes"], 4800, "{v}");
    assert!(
        matches!(result_within(r.handle, 10).await, Ok(())),
        "the run ends normally",
    );
}

/// A child that closes its IQ socket before opening its TCP output ends the run by
/// the disconnect — the run gives the child its exit grace, kills and reaps it —
/// and not by the output port's error, within the stop bound.
#[tokio::test]
async fn rtl_tcp_a_child_that_closes_its_iq_before_its_tcp_output_ends_the_run() {
    let mut rr = rtl_row(
        "fake_rtl_gone_out",
        &["--port", "$iq_port", "--read", "960", "--hold-open"],
    );
    rr["decoder"]["output"] = json!({"via": "tcp", "port": "$port", "parser": "json_lines"});
    let reg = registry(&[rr]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let r = start(stage, "fake_rtl_gone_out");
    send_ramp(&r.tx, 5, 480, 48_000);
    let at = tokio::time::Instant::now();
    assert!(
        matches!(result_within(r.handle, 8).await, Ok(())),
        "the run ends by the disconnect, and not by the output port's error",
    );
    assert!(at.elapsed() < Duration::from_secs(7), "the stop bound");
}

/// The rtl_tcp notes in a run's history, in order.
fn rtl_notes(notes: &Arc<Mutex<Vec<Value>>>) -> Vec<Value> {
    notes
        .lock()
        .unwrap()
        .iter()
        .filter_map(|n| {
            let v = &n["external"]["rtl_tcp"];
            (!v.is_null()).then(|| v.clone())
        })
        .collect()
}

/// A paced A/B/A of set-rate commands, then a stop: the notes come from the one
/// reader, in order, each at most a second apart; the last note is the last value,
/// A, not the B an out-of-order note could have left, and nothing is noted after
/// the stage returns on its normal stop.
#[tokio::test]
async fn rtl_tcp_a_rapid_aba_then_a_stop_persists_the_last_and_writes_nothing_after() {
    let reg = registry(&[rtl_row(
        "fake_rtl_aba",
        &[
            "--port",
            "$iq_port",
            "--slow-ab",
            "2400000",
            "2500000",
            "1100",
            "--end-rate",
            "2400000",
            "--read",
            "960",
            "--hold-open",
        ],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start(stage, "fake_rtl_aba");
    send_ramp(&r.tx, 1, 480, 48_000);
    for what in ["the port line", "the greeting line", "the report line"] {
        next_event(&mut r.rx_out, 10).await.expect(what);
    }
    r.cancel.cancel();
    assert!(matches!(
        result_within(r.handle, 10).await,
        Err(StageError::Cancelled)
    ));
    let cx = r.context.lock().unwrap().clone();
    let last = &cx["external"]["rtl_tcp"];
    assert_eq!(
        last["requested_hz"], 2_400_000,
        "the last note is the last value: {cx}",
    );
    // The full history: one reader's notes, each a whole record with the one
    // ignored kind, and the last one is exactly the context's state.
    let history = rtl_notes(&r.notes);
    assert!(!history.is_empty(), "{cx}");
    assert_eq!(
        history.last().unwrap(),
        last,
        "the last note is the context"
    );
    assert_eq!(
        history[0],
        json!({
            "leased_hz": 0,
            "delivered_hz": 48000,
            "requested_hz": null,
            "requested_center_hz": null,
            "ignored": [],
        }),
        "the bridge's rates before the first command: {history:?}"
    );
    for v in &history[1..] {
        assert_eq!(
            v,
            &json!({
                "leased_hz": 0,
                "delivered_hz": 48000,
                "requested_hz": v["requested_hz"],
                "requested_center_hz": null,
                "ignored": ["rate"],
            }),
            "a whole record: {v}"
        );
        assert!(
            matches!(v["requested_hz"].as_u64(), Some(2_400_000 | 2_500_000)),
            "a value the client sent: {v}"
        );
    }
    // A/B/A: an observed B note comes before the final A, so `[initial, A]` alone
    // fails — the middle value was noted where it was, not overwritten unseen.
    let b = history
        .iter()
        .position(|v| v["requested_hz"] == 2_500_000)
        .unwrap_or_else(|| panic!("B is observed in the history: {history:?}"));
    assert!(
        b + 1 < history.len(),
        "B is observed before the final A: {history:?}"
    );
    assert_eq!(
        history.last().unwrap()["requested_hz"],
        2_400_000,
        "the history ends at A: {history:?}"
    );
    assert!(
        history.len() <= 6,
        "{} notes for three commands, one per second at most: {history:?}",
        history.len()
    );
    let noted = r.notes.lock().unwrap().len();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(
        r.notes.lock().unwrap().len(),
        noted,
        "no note after the stage returns",
    );
    assert_eq!(
        *r.context.lock().unwrap(),
        cx,
        "nothing is written after the stage returns",
    );
}

/// An audio row hears 48 kHz audio frames under one WAV header: the fake reads the
/// header (its first line names what it said), then the samples.
#[tokio::test]
async fn an_audio_row_feeds_wav_to_the_program() {
    let reg = registry(&[audio_row("fake_wav", "wav")]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_WAV", "1"),
        ("FAKE_LINES", r#"{"text":"sonde","n":{bytes}}"#),
        ("FAKE_AFTER_BYTES", "1920"),
    ]);
    let mut r = start(stage, "fake_wav");
    for _ in 0..2 {
        r.tx.send(audio_frame(480, 48_000)).unwrap();
    }
    let v = next_event(&mut r.rx_out, 10).await.expect("the wav line");
    assert_eq!(
        v["wav"],
        json!({"rate_hz": 48_000, "bits": 16, "channels": 1}),
        "{v}"
    );
    let v = next_event(&mut r.rx_out, 10).await.expect("the fake line");
    assert_eq!(v["protocol"], "fake_wav", "{v}");
    assert_eq!(v["summary"], "sonde #1920", "{v}");
    assert_eq!(v["t_ns"], 5, "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// A rate change restarts the converter, never the header: the fake exits 3 on a second
/// `RIFF`, which would fail the stage.
#[tokio::test]
async fn a_wav_header_is_written_once_per_run() {
    let reg = registry(&[audio_row("fake_wav", "wav")]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_WAV", "1"),
        ("FAKE_LINES", r#"{"text":"done","n":{bytes}}"#),
        ("FAKE_AFTER_BYTES", "2000"),
    ]);
    let mut r = start(stage, "fake_wav");
    r.tx.send(audio_frame(480, 48_000)).unwrap();
    r.tx.send(audio_frame(480, 24_000)).unwrap();
    r.tx.send(audio_frame(480, 48_000)).unwrap();
    let v = next_event(&mut r.rx_out, 10).await.expect("the wav line");
    assert_eq!(v["wav"]["rate_hz"], 48_000, "{v}");
    // More than the first frame's 960 bytes arrived: the samples after the restart too.
    let v = next_event(&mut r.rx_out, 10).await.expect("the fake line");
    assert_eq!(v["text"], "done", "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// `container: raw` writes bare samples: a program wanting a header refuses them.
#[tokio::test]
async fn raw_audio_has_no_header() {
    let reg = registry(&[audio_row("fake_raw", "raw")]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([("FAKE_WAV", "1")]);
    let r = start(stage, "fake_raw");
    for _ in 0..2 {
        r.tx.send(audio_frame(480, 48_000)).unwrap();
    }
    match result_within(r.handle, 30).await {
        Err(StageError::Failed(m)) => {
            assert!(m.starts_with("fake_raw: "), "{m}");
            assert!(m.contains("fake_lines exited with 3"), "{m}");
            assert!(m.contains("error: wav header"), "{m}");
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    drop(r.tx);
}

/// A row's frames must be the stream its input names.
#[tokio::test]
async fn frames_of_the_other_stream_fail_the_stage() {
    let reg = registry(&[audio_row("fake_wav", "wav")]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([("FAKE_WAV", "1")]);
    let r = start(stage, "fake_wav");
    send(&r.tx, 1, 480, 48_000);
    match result_within(r.handle, 30).await {
        Err(StageError::Failed(m)) => assert_eq!(m, "fake_wav: expects audio frames"),
        other => panic!("expected Failed, got {other:?}"),
    }
    let reg = registry(&[json_row("fake_json", "cs16", "stdin", &[])]);
    let r = start(ExternalDecodeStage::new(Arc::new(reg)), "fake_json");
    r.tx.send(audio_frame(480, 48_000)).unwrap();
    match result_within(r.handle, 30).await {
        Err(StageError::Failed(m)) => assert_eq!(m, "fake_json: expects iq frames"),
        other => panic!("expected Failed, got {other:?}"),
    }
}

#[test]
fn params_take_the_mode_only() {
    let stage = ExternalDecodeStage::deferred(ModesHandle::default());
    let s = &stage.spec().params_schema;
    assert_eq!(stage.spec().kind, "external_decode");
    assert_eq!(stage.spec().inputs, [StreamKind::Iq, StreamKind::Audio]);
    // Events, then a handler's packets and transport stream where it gives them.
    assert_eq!(
        stage.spec().outputs,
        [StreamKind::Event, StreamKind::Packet, StreamKind::Ts]
    );
    assert_eq!(s.get("additionalProperties"), Some(&json!(false)), "{s:?}");
    assert_eq!(s.get("required"), Some(&json!(["mode"])), "{s:?}");
}

/// The registry of `rows` (as [`registry`]) with the handler file `alt`, which serves
/// `mode` with the fake program reading its lines from `lines` (so its events differ
/// from the row's own, whose lines come from `FAKE_LINES`).
fn registry_with_alt(rows: &[Value], mode: &str, lines: &Path) -> ModeRegistry {
    registry_with_alt_as(rows, mode, lines, |_| {})
}

/// [`registry_with_alt`] with `edit` applied to alt's entry for `mode`.
fn registry_with_alt_as(
    rows: &[Value],
    mode: &str,
    lines: &Path,
    edit: impl FnOnce(&mut Value),
) -> ModeRegistry {
    let (modes, handlers) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    for r in rows {
        let id = r["id"].as_str().unwrap();
        std::fs::write(modes.path().join(format!("{id}.json")), r.to_string()).unwrap();
    }
    let row = rows
        .iter()
        .find(|r| r["id"] == mode)
        .expect("the mode's row");
    let d = &row["decoder"];
    let mut alt = json!({
        "id": "alt",
        "name": "Alternative",
        "programs": [fake("fake_lines").display().to_string()],
        "install": {"url": "https://example.invalid/alt"},
        "modes": {mode: {
            "args": ["--lines-file", lines.display().to_string()],
            "input": d["input"],
            "output": d["output"],
        }}
    });
    edit(&mut alt["modes"][mode]);
    std::fs::write(handlers.path().join("alt.json"), alt.to_string()).unwrap();
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    stages.register(Arc::new(ExternalDecodeStage::deferred(
        ModesHandle::default(),
    )));
    let reg = ModeRegistry::load_with(&stages, Some(modes.path()), Some(handlers.path()));
    let alt = reg.handler(mode, "alt").expect("alt serves the mode");
    assert_eq!(alt.state, ModeState::Ready, "{:?}", alt.reason);
    reg
}

/// A handler file's program runs for the row's mode when the params name it, and every
/// event says which handler gave it: `alt`, or the row's own (its first program).
#[tokio::test]
async fn a_handler_files_program_runs_for_the_rows_mode() {
    let dir = tempfile::tempdir().unwrap();
    let lines = dir.path().join("alt-lines");
    std::fs::write(&lines, r#"{"text":"from alt","n":2}"#).unwrap();
    let rows = [json_row("fake_json", "cs16", "stdin", &[])];
    let reg = Arc::new(registry_with_alt(&rows, "fake_json", &lines));
    let env = [("FAKE_LINES", r#"{"text":"from the row","n":1}"#)];

    let stage = ExternalDecodeStage::new(reg.clone()).with_env(env);
    let params = json!({"mode": "fake_json", "handler": "alt"});
    assert_eq!(stage.outputs_for(&params), [StreamKind::Event]);
    let mut r = start_params(stage, params, false);
    send(&r.tx, 4, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["summary"], "from alt #2", "{v}");
    assert_eq!(v["protocol"], "fake_json", "{v}");
    assert_eq!(v["handler"], "alt", "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));

    // The row names its program by path: its own handler is the program's file name.
    let own = "fake_lines";
    let stage = ExternalDecodeStage::new(reg.clone()).with_env(env);
    let mut r = start(stage, "fake_json");
    send(&r.tx, 4, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["summary"], "from the row #1", "{v}");
    assert_eq!(v["handler"], own, "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));

    // A handler the mode does not have fails the run, naming it.
    let stage = ExternalDecodeStage::new(reg).with_env(env);
    let r = start_params(
        stage,
        json!({"mode": "fake_json", "handler": "nope"}),
        false,
    );
    let e = result_within(r.handle, 10).await.unwrap_err();
    assert_eq!(
        e.to_string(),
        "stage failed: external_decode: mode fake_json has no handler nope"
    );
}

/// A program's arguments take the job's band width from `$bandwidth_hz`, and a run
/// after a retune (the graph is rebuilt with the new tuning) takes the new one.
#[tokio::test]
async fn a_programs_arguments_take_the_jobs_bandwidth() {
    let dir = tempfile::tempdir().unwrap();
    let lines = dir.path().join("alt-lines");
    std::fs::write(&lines, r#"{"text":"{argv}","n":2}"#).unwrap();
    let rows = [json_row("fake_json", "cs16", "stdin", &[])];
    let reg = Arc::new(registry_with_alt_as(&rows, "fake_json", &lines, |e| {
        e["args"] = json!([
            "--lines-file",
            lines.display().to_string(),
            "--width",
            "$bandwidth_hz"
        ]);
    }));
    for bw in [1_500_000u64, 2_000_000] {
        let stage = ExternalDecodeStage::new(reg.clone());
        let params = json!({"mode": "fake_json", "handler": "alt", "bandwidth_hz": bw});
        let mut r = start_params(stage, params, false);
        send(&r.tx, 4, 480, 48_000);
        let v = next_event(&mut r.rx_out, 10).await.expect("an event");
        let text = v["text"].as_str().unwrap_or_default();
        assert!(text.ends_with(&format!("--width {bw}")), "{v}");
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    }
}

/// A handler file entry's `extra` fields are read from the line by their pointers and
/// added beside the row's; the row's own handler adds none.
#[tokio::test]
async fn a_handler_files_extra_fields_reach_its_events() {
    let dir = tempfile::tempdir().unwrap();
    let lines = dir.path().join("alt-lines");
    std::fs::write(&lines, r#"{"text":"from alt","n":2,"lvl":-31.5}"#).unwrap();
    let mut row = json_row("fake_json", "cs16", "stdin", &[]);
    row["decoder"]["output"]["fields"] = json!({"text": "/text", "n": "/n"});
    let rows = [row];
    let reg = Arc::new(registry_with_alt_as(&rows, "fake_json", &lines, |e| {
        e["extra"] = json!({"level": "/lvl", "absent": "/nope"});
    }));
    let env = [("FAKE_LINES", r#"{"text":"from the row","n":1,"lvl":-40}"#)];

    let stage = ExternalDecodeStage::new(reg.clone()).with_env(env);
    let mut r = start_params(stage, json!({"mode": "fake_json", "handler": "alt"}), false);
    send(&r.tx, 4, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(
        (&v["text"], &v["n"]),
        (&json!("from alt"), &json!(2)),
        "{v}"
    );
    assert_eq!(v["level"], -31.5, "{v}");
    assert!(v.get("absent").is_none(), "{v}");
    assert!(v.get("lvl").is_none(), "the map names only its fields: {v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));

    let stage = ExternalDecodeStage::new(reg).with_env(env);
    let mut r = start(stage, "fake_json");
    send(&r.tx, 4, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["text"], "from the row", "{v}");
    assert!(v.get("level").is_none(), "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// The shipped `handlers/multimon.json`'s `pocsag_decode` entry: multimon-ng's POCSAG
/// line through its `fields` gives the row's event, `text` with `<EOT>` stripped. Only
/// the program and its arguments are the fake's; the entry's input, output and field map
/// are the file's.
#[tokio::test]
async fn the_multimon_handler_entry_maps_a_pocsag_line() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../handlers/multimon.json");
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("handlers/multimon.json: {e}"));
    let mut file: Value = serde_json::from_str(&text).expect("the file parses");
    assert_eq!(file["id"], "multimon");
    let dir = tempfile::tempdir().unwrap();
    let lines = dir.path().join("multimon-lines");
    std::fs::write(
        &lines,
        "POCSAG1200: Address: 1234567  Function: 3  Alpha:   HELLO ZETA<EOT>\n",
    )
    .unwrap();
    file["programs"] = json!([fake("fake_lines").display().to_string()]);
    file["modes"]["pocsag_decode"]["args"] = json!(["--lines-file", lines.display().to_string()]);
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(
        modes.join("pocsag_decode.json"),
        include_str!("../../../modes/pocsag_decode.json"),
    )
    .unwrap();
    let handlers = dir.path().join("handlers");
    std::fs::create_dir_all(&handlers).unwrap();
    std::fs::write(handlers.join("multimon.json"), file.to_string()).unwrap();
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    stages.register(Arc::new(ExternalDecodeStage::deferred(
        ModesHandle::default(),
    )));
    let reg = ModeRegistry::load_with(&stages, Some(&modes), Some(&handlers));
    let h = reg
        .handler("pocsag_decode", "multimon")
        .expect("multimon serves pocsag_decode");
    assert_eq!(h.state, ModeState::Ready, "{:?}", h.reason);

    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start_params(
        stage,
        json!({"mode": "pocsag_decode", "handler": "multimon"}),
        false,
    );
    // fake_lines writes its lines after 1024 bytes of input.
    for _ in 0..4 {
        r.tx.send(audio_frame(480, 22_050)).unwrap();
    }
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("the POCSAG event");
    assert_eq!(v["protocol"], "pocsag", "{v}");
    assert_eq!(v["handler"], "multimon", "{v}");
    assert_eq!(v["address"], 1234567, "{v}");
    assert_eq!(v["function"], 3, "{v}");
    assert_eq!(v["baud"], 1200, "{v}");
    assert_eq!(v["kind"], "alpha", "{v}");
    assert_eq!(v["text"], "HELLO ZETA", "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// acarsdec 4.3.1's (the f00b4r0 fork's) `--output json:file` line for the `acars_decode`
/// row's own synthesised H1 position report, recorded from the real program run as the
/// shipped entry runs it, with `-i zeta-test` added so the line carries no host name.
const ACARSDEC_H1: &str = r#"{"timestamp":1797082325.236937,"station_id":"zeta-test","channel":0,"freq":0.000,"level":-10.0,"noise":-91.9,"error":0,"mode":"2","label":"H1","block_id":"2","ack":false,"tail":"VH-ZET","flight":"ZET001","msgno":"M01A","text":"POSS27231E153071,ALPHA,025131,165,BRAVO,025351,CHARL,M9,252035,168","sublabel":"M1","assstat":"skipped","app":{"name":"acarsdec","ver":"4.3.1-1-21-gdfd62e2"}}"#;
/// Its line for a synthesised media advisory (label SA) of the same made-up aircraft,
/// which libacars decodes: the decoded fields are the `libacars` object. Recorded the
/// same way.
const ACARSDEC_SA: &str = r#"{"timestamp":1797082326.2427411,"station_id":"zeta-test","channel":0,"freq":0.000,"level":-10.0,"noise":-91.9,"error":0,"mode":"2","label":"SA","block_id":"2","ack":false,"tail":"VH-ZET","flight":"ZET001","msgno":"S02A","text":"0EV025131V/","assstat":"skipped","libacars":{"media-adv":{"err":false,"version":0,"current_link":{"code":"V","descr":"VHF ACARS","established":true,"time":{"hour":2,"min":51,"sec":31}},"links_avail":[{"code":"V","descr":"VHF ACARS"}]}},"app":{"name":"acarsdec","ver":"4.3.1-1-21-gdfd62e2"}}"#;

/// Its line for a synthesised empty downlink (label Q0, a link test): the text is there,
/// and empty. Recorded the same way.
const ACARSDEC_Q0: &str = r#"{"timestamp":1797090424.2470319,"station_id":"zeta-test","channel":0,"freq":0.000,"level":-10.0,"noise":-91.9,"error":0,"mode":"2","label":"Q0","block_id":"2","ack":false,"tail":"VH-ZET","flight":"ZET001","msgno":"S03A","text":"","assstat":"skipped","app":{"name":"acarsdec","ver":"4.3.1-1-21-gdfd62e2"}}"#;
/// That line with `text` taken out and `flight` and `msgno` emptied by hand: what
/// acarsdec's source (`output.c`) writes for a downlink block that ends straight after its
/// block id, with no text part at all. The row's fixture generator makes no such block, so none was recorded.
const ACARSDEC_Q0_NO_TEXT: &str = r#"{"timestamp":1797090424.2470319,"station_id":"zeta-test","channel":0,"freq":0.000,"level":-10.0,"noise":-91.9,"error":0,"mode":"2","label":"Q0","block_id":"2","ack":false,"tail":"VH-ZET","flight":"","msgno":"","assstat":"skipped","app":{"name":"acarsdec","ver":"4.3.1-1-21-gdfd62e2"}}"#;

/// One recorded line through the shipped `handlers/acarsdec.json`'s `acars_decode` entry,
/// with the row's own `modes/acars_decode.json`: the entry's input, output, constants and
/// field map are the files'; only the program and its arguments are the fake's.
async fn one_acarsdec_line(line: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../handlers/acarsdec.json");
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("handlers/acarsdec.json: {e}"));
    let mut file: Value = serde_json::from_str(&text).expect("the file parses");
    assert_eq!(file["id"], "acarsdec");
    let dir = tempfile::tempdir().unwrap();
    let lines = dir.path().join("acarsdec-lines");
    std::fs::write(&lines, format!("{line}\n")).unwrap();
    file["programs"] = json!([fake("fake_lines").display().to_string()]);
    file["modes"]["acars_decode"]["args"] = json!(["--lines-file", lines.display().to_string()]);
    file.as_object_mut().unwrap().remove("version");
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(
        modes.join("acars_decode.json"),
        include_str!("../../../modes/acars_decode.json"),
    )
    .unwrap();
    let handlers = dir.path().join("handlers");
    std::fs::create_dir_all(&handlers).unwrap();
    std::fs::write(handlers.join("acarsdec.json"), file.to_string()).unwrap();
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    stages.register(Arc::new(ExternalDecodeStage::deferred(
        ModesHandle::default(),
    )));
    let reg = ModeRegistry::load_with(&stages, Some(&modes), Some(&handlers));
    let h = reg
        .handler("acars_decode", "acarsdec")
        .expect("acarsdec serves acars_decode");
    assert_eq!(h.state, ModeState::Ready, "{:?}", h.reason);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start_params(
        stage,
        json!({"mode": "acars_decode", "handler": "acarsdec"}),
        false,
    );
    // fake_lines writes its lines after 1024 bytes of input.
    for _ in 0..4 {
        r.tx.send(audio_frame(480, 48_000)).unwrap();
    }
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("the line's event");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    v
}

/// The entry on acarsdec's line for the row's own position report: the row's subject key
/// (`reg`) and every field of the row's schema the program reports, each named with
/// `.get()` so a field the mapping dropped fails the test. The program reports no
/// `downlink` and no `crc_ok`: the entry runs it with `-A` (aircraft messages only) and it
/// prints only blocks whose check passed, so both are the entry's constants. It reports no
/// position either: `lat`, `lon` and `alt_ft` are the row's own reading of the text.
/// Its `ack` is `false` for no acknowledgement, which the row's `ack` (a string or null)
/// cannot hold: the entry leaves `ack` unmapped and gives the program's value as
/// `ack_raw`. What the row's schema lacks is under the entry's `extra` names, and nothing
/// else of the line (the station id, the program's name) reaches the event.
#[tokio::test]
async fn the_acarsdec_handler_entry_maps_a_position_report() {
    let v = one_acarsdec_line(ACARSDEC_H1).await;
    assert_eq!(v.get("protocol"), Some(&json!("acars")), "{v}");
    assert_eq!(v.get("handler"), Some(&json!("acarsdec")), "{v}");
    assert_eq!(v.get("reg"), Some(&json!("VH-ZET")), "{v}");
    assert_eq!(v.get("mode"), Some(&json!("2")), "{v}");
    assert_eq!(v.get("label"), Some(&json!("H1")), "{v}");
    assert_eq!(v.get("block_id"), Some(&json!("2")), "{v}");
    assert_eq!(v.get("msg_no"), Some(&json!("M01A")), "{v}");
    assert_eq!(v.get("flight"), Some(&json!("ZET001")), "{v}");
    assert_eq!(
        v.get("text"),
        Some(&json!(
            "POSS27231E153071,ALPHA,025131,165,BRAVO,025351,CHARL,M9,252035,168"
        )),
        "{v}"
    );
    assert_eq!(v.get("crc_ok"), Some(&json!(true)), "{v}");
    assert_eq!(v.get("downlink"), Some(&json!(true)), "{v}");
    assert!((v["lat"].as_f64().unwrap() + 27.385).abs() < 1e-3, "{v}");
    assert!((v["lon"].as_f64().unwrap() - 153.1183).abs() < 1e-3, "{v}");
    assert_eq!(v.get("alt_ft"), Some(&json!(16500)), "{v}");
    assert!(
        (v["position"]["lat"].as_f64().unwrap() + 27.385).abs() < 1e-3,
        "{v}"
    );
    assert!(v.get("ack").is_none(), "{v}");
    assert_eq!(v.get("ack_raw"), Some(&json!(false)), "{v}");
    assert_eq!(v.get("sublabel"), Some(&json!("M1")), "{v}");
    assert_eq!(v.get("level_db"), Some(&json!(-10.0)), "{v}");
    assert_eq!(v.get("noise_db"), Some(&json!(-91.9)), "{v}");
    assert_eq!(v.get("errors"), Some(&json!(0)), "{v}");
    for unmapped in ["station_id", "app", "tail", "msgno", "timestamp", "assstat"] {
        assert!(v.get(unmapped).is_none(), "{unmapped}: {v}");
    }
}

/// The entry on acarsdec's lines for an empty downlink. With an empty text the event's
/// `text` is the empty string, as the row's own decoder gives. With no text part at all
/// the program leaves `text` out, and so does the event: the row's `text` is a string, so
/// it is never `null`. Every field the event does carry fits the type the row's schema
/// declares for it.
#[tokio::test]
async fn the_acarsdec_handler_entry_never_gives_a_null_text() {
    let row: Value =
        serde_json::from_str(include_str!("../../../modes/acars_decode.json")).unwrap();
    let props = row["event"]["schema"]["properties"].as_object().unwrap();
    let fits = |v: &Value| {
        for (name, schema) in props {
            let Some(got) = v.get(name) else { continue };
            let kind = match got {
                Value::Null => "null",
                Value::Bool(_) => "boolean",
                Value::String(_) => "string",
                Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
                Value::Number(_) => "number",
                _ => "other",
            };
            let allowed: Vec<&str> = match &schema["type"] {
                Value::String(t) => vec![t.as_str()],
                Value::Array(ts) => ts.iter().filter_map(Value::as_str).collect(),
                _ => vec![],
            };
            let ok = allowed.contains(&kind) || (kind == "integer" && allowed.contains(&"number"));
            assert!(ok, "{name}: {got} is not {allowed:?} in {v}");
        }
    };
    let v = one_acarsdec_line(ACARSDEC_Q0).await;
    assert_eq!(v.get("label"), Some(&json!("Q0")), "{v}");
    assert_eq!(v.get("text"), Some(&json!("")), "{v}");
    assert_eq!(v.get("flight"), Some(&json!("ZET001")), "{v}");
    fits(&v);

    let v = one_acarsdec_line(ACARSDEC_Q0_NO_TEXT).await;
    assert_eq!(v.get("reg"), Some(&json!("VH-ZET")), "{v}");
    assert_eq!(v.get("label"), Some(&json!("Q0")), "{v}");
    assert!(v.get("text").is_none(), "{v}");
    assert_eq!(v.get("flight"), Some(&json!("")), "{v}");
    assert_eq!(v.get("downlink"), Some(&json!(true)), "{v}");
    assert_eq!(v.get("summary"), Some(&json!("VH-ZET Q0")), "{v}");
    fits(&v);
}

/// The entry on acarsdec's line for a message libacars decodes: the decoded fields are
/// the event's `libacars`, whole. The text is no position report, so the event has no
/// position.
#[tokio::test]
async fn the_acarsdec_handler_entry_puts_libacars_fields_under_extra() {
    let v = one_acarsdec_line(ACARSDEC_SA).await;
    assert_eq!(v.get("reg"), Some(&json!("VH-ZET")), "{v}");
    assert_eq!(v.get("label"), Some(&json!("SA")), "{v}");
    assert_eq!(v.get("text"), Some(&json!("0EV025131V/")), "{v}");
    assert_eq!(
        v.pointer("/libacars/media-adv/current_link/descr"),
        Some(&json!("VHF ACARS")),
        "{v}"
    );
    assert!(v.get("position").is_none(), "{v}");
}

/// AIS-catcher 0.71's `-o 5` line for a type 1 position report (the row's own synthesised
/// one), recorded from the real program run as the shipped entry runs it.
const AIS_CATCHER_TYPE_1: &str = r#"{"class":"AIS","device":"AIS-catcher","version":71,"driver":7,"hardware":"File (RAW)","rxtime":"20261209232026","rxuxtime":1796858426.85198,"scaled":true,"channel":"?","nmea":["!AIVDM,1,1,,,17Odch@P1s:tra9hE:B1hgwp0000,0*1B"],"signalpower":-6.750234,"ppm":0.014284,"type":1,"repeat":0,"mmsi":503000001,"status":0,"status_text":"Under way using engine","turn_unscaled":-128,"speed":12.3,"accuracy":false,"lon":153.117493,"lat":-27.384199,"course":45,"maneuver":0,"power":false,"raim":false,"radio":0}"#;
/// Its line for a type 5 static report, which is two NMEA sentences on the air: one
/// object, the sentences joined by the program, the destination decoded. Recorded from the
/// real program on a synthesised report of a made-up vessel.
const AIS_CATCHER_TYPE_5: &str = r#"{"class":"AIS","device":"AIS-catcher","version":71,"driver":7,"hardware":"File (RAW)","rxtime":"20261209232026","rxuxtime":1796858426.85235,"scaled":true,"channel":"?","nmea":["!AIVDM,2,1,0,,57Odch@29E45He`E@41`E@61@E=@0000000000161@:5540Ht<U1Dm84,0*27","!AIVDM,2,2,0,,3lU000000000000,2*5F"],"signalpower":-6.613043,"ppm":0.000751,"type":5,"repeat":0,"mmsi":503000001,"ais_version":0,"imo":9000001,"callsign":"VKZETA","shipname":"ZETA TEST","shiptype":70,"shiptype_text":"Cargo ships - all ships of this type","to_bow":10,"to_stern":10,"to_port":5,"to_starboard":5,"epfd":1,"epfd_text":"GPS","eta":"00-00T24:60Z","draught":5,"destination":"TEST PORT","dte":false}"#;
/// Its line for a type 1 position report whose payload carries out-of-range values: lat 92,
/// lon 182, course 360.1 and heading 360, which the built-in decoder reads as `null`. The
/// program forwards them raw. Recorded from the real program on a synthesised report.
const AIS_CATCHER_OUT_OF_RANGE: &str = r#"{"class":"AIS","device":"AIS-catcher","version":71,"driver":7,"hardware":"File (RAW)","rxtime":"20261210002851","rxuxtime":1796862531.17345,"scaled":true,"channel":"?","nmea":["!AIVDM,1,1,,,17Odch@P1s=18D0la90>4KAp0000,0*27"],"signalpower":-0.832316,"ppm":-0.043426,"type":1,"repeat":0,"mmsi":503000001,"status":0,"status_text":"Under way using engine","turn_unscaled":-128,"speed":12.3,"accuracy":false,"lon":182,"lat":92,"course":360.100006,"heading":360,"maneuver":0,"power":false,"raim":false,"radio":0}"#;
/// Its line for a type 21 aid-to-navigation report (a special mark, virtual), whose name
/// the program reports as `/name`, not `/shipname`. Recorded from the real program on a
/// synthesised report of a made-up mark.
const AIS_CATCHER_ATON: &str = r#"{"class":"AIS","device":"AIS-catcher","version":71,"driver":7,"hardware":"File (RAW)","rxtime":"20261210002857","rxuxtime":1796862537.69505,"scaled":true,"channel":"?","nmea":["!AIVDM,1,1,,,E>lsonO72h9`4b00000000000005NMDTp:U90000000010,4*1A"],"signalpower":-0.719507,"ppm":0.001139,"type":21,"repeat":0,"mmsi":995031001,"aid_type":30,"aid_type_text":"Special Mark","name":"NE SPIT","accuracy":false,"lon":153.117493,"lat":-27.384199,"to_bow":0,"to_stern":0,"to_port":0,"to_starboard":0,"epfd":0,"epfd_text":"Undefined","second":0,"off_position":false,"aton_status":0,"raim":false,"virtual_aid":true,"assigned":false}"#;

/// The shipped `handlers/ais_catcher.json`'s `ais_decode` entry on AIS-catcher's JSON
/// lines: a position report and a two-sentence static report are one event each through
/// `json_lines` and the entry's `fields`, the static report with its destination, and
/// nothing else is published (no blank event for a second sentence). No event has a
/// `channel`. Only the program and its arguments are the fake's; the entry's input,
/// output and field map are the file's.
#[tokio::test]
async fn the_ais_catcher_handler_entry_maps_a_position_and_a_two_sentence_static_report() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../handlers/ais_catcher.json");
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("handlers/ais_catcher.json: {e}"));
    let mut file: Value = serde_json::from_str(&text).expect("the file parses");
    assert_eq!(file["id"], "ais_catcher");
    let dir = tempfile::tempdir().unwrap();
    let lines = dir.path().join("ais-lines");
    std::fs::write(
        &lines,
        format!("{AIS_CATCHER_TYPE_1}\n{AIS_CATCHER_TYPE_5}\n"),
    )
    .unwrap();
    file["programs"] = json!([fake("fake_lines").display().to_string()]);
    file["modes"]["ais_decode"]["args"] = json!(["--lines-file", lines.display().to_string()]);
    file.as_object_mut().unwrap().remove("version");
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(
        modes.join("ais_decode.json"),
        include_str!("../../../modes/ais_decode.json"),
    )
    .unwrap();
    let handlers = dir.path().join("handlers");
    std::fs::create_dir_all(&handlers).unwrap();
    std::fs::write(handlers.join("ais_catcher.json"), file.to_string()).unwrap();
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    stages.register(Arc::new(ExternalDecodeStage::deferred(
        ModesHandle::default(),
    )));
    let reg = ModeRegistry::load_with(&stages, Some(&modes), Some(&handlers));
    let h = reg
        .handler("ais_decode", "ais_catcher")
        .expect("ais_catcher serves ais_decode");
    assert_eq!(h.state, ModeState::Ready, "{:?}", h.reason);

    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start_params(
        stage,
        json!({"mode": "ais_decode", "handler": "ais_catcher"}),
        false,
    );
    // fake_lines writes its lines after 1024 bytes of input.
    for _ in 0..4 {
        r.tx.send(iq_frame(&tone(480), 48_000)).unwrap();
    }
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("the position report");
    assert_eq!(v["protocol"], "ais", "{v}");
    assert_eq!(v["handler"], "ais_catcher", "{v}");
    assert_eq!(v["mmsi"], 503000001, "{v}");
    assert_eq!(v["msg_type"], 1, "{v}");
    assert!((v["lat"].as_f64().unwrap() + 27.3842).abs() < 1e-4, "{v}");
    assert!((v["lon"].as_f64().unwrap() - 153.1175).abs() < 1e-4, "{v}");
    assert_eq!(v["sog_kt"], 12.3, "{v}");
    assert_eq!(v["cog_deg"].as_f64(), Some(45.0), "{v}");
    assert_eq!(v["nav_status"], 0, "{v}");
    assert!(v.get("channel").is_none(), "{v}");
    assert_eq!(
        v["nmea"],
        json!(["!AIVDM,1,1,,,17Odch@P1s:tra9hE:B1hgwp0000,0*1B"]),
        "{v}"
    );
    assert_eq!(v["signal_power_db"], -6.750234, "{v}");

    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("the static report");
    assert_eq!(v["mmsi"], 503000001, "{v}");
    assert_eq!(v["msg_type"], 5, "{v}");
    assert_eq!(v["name"], "ZETA TEST", "{v}");
    assert_eq!(v["callsign"], "VKZETA", "{v}");
    assert_eq!(v["destination"], "TEST PORT", "{v}");
    assert_eq!(v["imo"], 9000001, "{v}");
    assert_eq!(v["ship_type"], 70, "{v}");
    assert_eq!(v["nmea"].as_array().map(Vec::len), Some(2), "{v}");
    assert!(v.get("channel").is_none(), "{v}");

    // Two messages, two events: the static report's second sentence makes none of its own.
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    let third = next_event(&mut r.rx_out, 1).await;
    assert!(third.is_none(), "{third:?}");
}

/// One recorded line through the shipped `handlers/ais_catcher.json`'s `ais_decode`
/// entry, with the row's own `modes/ais_decode.json`: the entry's input, output and field
/// map are the files'; only the program is the fake's.
async fn one_ais_catcher_line(line: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../handlers/ais_catcher.json");
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("handlers/ais_catcher.json: {e}"));
    let mut file: Value = serde_json::from_str(&text).expect("the file parses");
    let dir = tempfile::tempdir().unwrap();
    let lines = dir.path().join("ais-lines");
    std::fs::write(&lines, format!("{line}\n")).unwrap();
    file["programs"] = json!([fake("fake_lines").display().to_string()]);
    file["modes"]["ais_decode"]["args"] = json!(["--lines-file", lines.display().to_string()]);
    file.as_object_mut().unwrap().remove("version");
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(
        modes.join("ais_decode.json"),
        include_str!("../../../modes/ais_decode.json"),
    )
    .unwrap();
    let handlers = dir.path().join("handlers");
    std::fs::create_dir_all(&handlers).unwrap();
    std::fs::write(handlers.join("ais_catcher.json"), file.to_string()).unwrap();
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    stages.register(Arc::new(ExternalDecodeStage::deferred(
        ModesHandle::default(),
    )));
    let reg = ModeRegistry::load_with(&stages, Some(&modes), Some(&handlers));
    let h = reg
        .handler("ais_decode", "ais_catcher")
        .expect("ais_catcher serves ais_decode");
    assert_eq!(h.state, ModeState::Ready, "{:?}", h.reason);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start_params(
        stage,
        json!({"mode": "ais_decode", "handler": "ais_catcher"}),
        false,
    );
    for _ in 0..4 {
        r.tx.send(iq_frame(&tone(480), 48_000)).unwrap();
    }
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("the line's event");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    v
}

/// The entry on AIS-catcher's JSON line for a type 21 aid-to-navigation report (a special
/// mark, virtual): the entry maps the aid's name (the program reports it as `/name`), and
/// the position of the fix the program decoded. Every field is named with `.get()`, so a
/// field the mapping dropped fails the test, not reads past it.
#[tokio::test]
async fn the_ais_catcher_handler_entry_maps_an_aton_name() {
    let v = one_ais_catcher_line(AIS_CATCHER_ATON).await;
    assert_eq!(v.get("mmsi"), Some(&json!(995031001)), "{v}");
    assert_eq!(v.get("name"), Some(&json!("NE SPIT")), "{v}");
    assert_eq!(v.get("aton_type"), Some(&json!(30)), "{v}");
    assert_eq!(v.get("virtual_aton"), Some(&json!(true)), "{v}");
    assert!((v["lat"].as_f64().unwrap() + 27.3842).abs() < 1e-4, "{v}");
    assert!((v["lon"].as_f64().unwrap() - 153.1175).abs() < 1e-4, "{v}");
    assert!(
        (v["position"]["lat"].as_f64().unwrap() + 27.3842).abs() < 1e-4,
        "{v}"
    );
}

/// The type 5 line with a `name` key added by hand beside its `shipname`: the entry tries
/// `/shipname` first, so the vessel's own name wins over the program's spare `name` field.
const AIS_CATCHER_TYPE_5_BOTH_NAMES: &str = r#"{"class":"AIS","device":"AIS-catcher","version":71,"driver":7,"hardware":"File (RAW)","rxtime":"20261209232026","rxuxtime":1796858426.85235,"scaled":true,"channel":"?","nmea":["!AIVDM,2,1,0,,57Odch@29E45He`E@41`E@61@E=@0000000000161@:5540Ht<U1Dm84,0*27","!AIVDM,2,2,0,,3lU000000000000,2*5F"],"signalpower":-6.613043,"ppm":0.000751,"type":5,"repeat":0,"name":"NOT THE NAME","mmsi":503000001,"ais_version":0,"imo":9000001,"callsign":"VKZETA","shipname":"ZETA TEST","shiptype":70,"shiptype_text":"Cargo ships - all ships of this type","to_bow":10,"to_stern":10,"to_port":5,"to_starboard":5,"epfd":1,"epfd_text":"GPS","eta":"00-00T24:60Z","draught":5,"destination":"TEST PORT","dte":false}"#;

/// The entry on that line: `/shipname` wins over `/name`, per the pointer order
/// `["/shipname", "/name"]`.
#[tokio::test]
async fn the_ais_catcher_handler_entry_prefers_shipname_over_name() {
    let v = one_ais_catcher_line(AIS_CATCHER_TYPE_5_BOTH_NAMES).await;
    assert_eq!(v.get("name"), Some(&json!("ZETA TEST")), "{v}");
    assert_eq!(v.get("mmsi"), Some(&json!(503000001)), "{v}");
}

/// The entry on AIS-catcher's JSON line for a type 1 position report whose payload carries
/// lat 92, lon 182, course 360.1 and heading 360, all `null` from the built-in decoder:
/// read `null` from the handler too, with no position, and a field the line leaves out
/// (a position report has no name) read `null`, never absent.
#[tokio::test]
async fn the_ais_catcher_handler_entry_nulls_an_out_of_range_position() {
    let v = one_ais_catcher_line(AIS_CATCHER_OUT_OF_RANGE).await;
    assert_eq!(v.get("mmsi"), Some(&json!(503000001)), "{v}");
    assert_eq!(v.get("sog_kt"), Some(&json!(12.3)), "{v}");
    assert_eq!(v.get("nav_status"), Some(&json!(0)), "{v}");
    for field in ["lat", "lon", "cog_deg", "heading_deg"] {
        assert_eq!(v.get(field), Some(&Value::Null), "{field} in {v}");
    }
    assert_eq!(
        v.get("name"),
        Some(&Value::Null),
        "a mapped field the line omits reads null, never absent"
    );
    assert!(v.get("position").is_none(), "{v}");
    assert_eq!(v["summary"], "503000001 12.3", "{v}");
}

/// The packet output follows the handler the params name: `alt`'s entry gives packets,
/// the row's own does not.
#[test]
fn the_packet_output_follows_the_handlers_block() {
    let dir = tempfile::tempdir().unwrap();
    let lines = dir.path().join("alt-lines");
    let rows = [json_row("fake_json", "cs16", "stdin", &[])];
    let reg = registry_with_alt_as(&rows, "fake_json", &lines, |e| {
        e["args"] = json!(["--pcap-port", "$packet_port"]);
        e["packets"] = json!({"via": "tcp", "port": "$packet_port", "parser": "pcap"});
    });
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    assert_eq!(
        stage.outputs_for(&json!({"mode": "fake_json", "handler": "alt"})),
        [StreamKind::Event, StreamKind::Packet]
    );
    assert_eq!(
        stage.outputs_for(&json!({"mode": "fake_json"})),
        [StreamKind::Event]
    );
}

/// A little-endian pcap stream of link type 147 holding `records`.
fn pcap(records: &[Vec<u8>]) -> Vec<u8> {
    let mut s = Vec::new();
    s.extend(0xa1b2_c3d4u32.to_le_bytes());
    s.extend(2u16.to_le_bytes());
    s.extend(4u16.to_le_bytes());
    s.extend([0u8; 8]);
    s.extend(262_144u32.to_le_bytes());
    s.extend(147u32.to_le_bytes());
    for (i, r) in records.iter().enumerate() {
        for v in [i as u32, 0, r.len() as u32, r.len() as u32] {
            s.extend(v.to_le_bytes());
        }
        s.extend(r);
    }
    s
}

/// `json_row` with a packets block (pcap on `$packet_port`, 147 read as `mode_s`) fed by
/// `fake_lines` from `file`, with `extra` args.
fn packets_row(id: &str, file: &Path, extra: &[&str]) -> Value {
    let file = file.display().to_string();
    let mut args = vec!["--pcap-port", "$packet_port", "--pcap-file", &file];
    args.extend(extra);
    let mut r = json_row(id, "cs16", "stdin", &args);
    r["decoder"]["packets"] = json!({
        "via": "tcp", "port": "$packet_port", "parser": "pcap",
        "link_types": {"147": "mode_s"}
    });
    r
}

/// The next packet on `rx` within `secs`: its frame.
async fn next_packet(rx: &mut broadcast::Receiver<Frame>, secs: u64) -> Option<Frame> {
    match tokio::time::timeout(Duration::from_secs(secs), rx.recv()).await {
        Ok(Ok(f)) => Some(f),
        _ => None,
    }
}

/// Poll the context until `external.packets` is a string, for at most `within`.
async fn packets_note(r: &Running, within: Duration) -> Option<String> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        let cx = r.context.lock().unwrap().clone();
        if let Some(s) = cx["external"]["packets"].as_str() {
            return Some(s.to_string());
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn a_row_without_packets_has_no_packet_output() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("p.pcap");
    let reg = registry(&[
        json_row("plain", "cs16", "stdin", &[]),
        packets_row("with_packets", &file, &[]),
    ]);
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    assert_eq!(
        stage.outputs_for(&json!({"mode": "plain"})),
        [StreamKind::Event]
    );
    assert_eq!(
        stage.outputs_for(&json!({"mode": "with_packets"})),
        [StreamKind::Event, StreamKind::Packet]
    );
    assert_eq!(
        stage.outputs_for(&json!({"mode": "nope"})),
        [StreamKind::Event]
    );
    let empty = ExternalDecodeStage::deferred(ModesHandle::default());
    assert_eq!(
        empty.outputs_for(&json!({"mode": "with_packets"})),
        [StreamKind::Event]
    );
}

#[tokio::test]
async fn a_programs_packets_reach_its_packet_output() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("p.pcap");
    let records: Vec<Vec<u8>> = (0u8..3).map(|i| vec![0x8d, i, 0xa5, i, 0x5a]).collect();
    std::fs::write(&file, pcap(&records)).unwrap();
    let reg = registry(&[packets_row("fake_pk", &file, &[])]);
    let stage = ExternalDecodeStage::new(Arc::new(reg))
        .with_env([("FAKE_LINES", r#"{"text":"hi","n":1}"#)]);
    let mut r = start_with(stage, "fake_pk", true);
    let mut rx = r.bus.subscribe(r.packets.as_ref().unwrap()).unwrap();
    send(&r.tx, 4, 480, 48_000);
    for want in &records {
        let f = next_packet(&mut rx, 10).await.expect("a packet");
        assert_eq!(f.provenance.span, prov().span);
        match f.payload {
            Payload::Packet { link_type, data } => {
                assert_eq!(link_type, zeta_core::stream::LinkType::ModeS);
                assert_eq!(&data[..], &want[..]);
            }
            other => panic!("expected a packet, got {:?}", other.kind()),
        }
    }
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["summary"], "hi #1", "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// A program whose packets leave after its input ended, as it exits: the run reads its
/// packet output to the end (the program closing it) before it ends.
#[tokio::test]
async fn packets_written_as_the_input_ends_are_still_read() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("p.pcap");
    let records: Vec<Vec<u8>> = (0u8..3).map(|i| vec![0x8d, i, 0xa5, i, 0x5a]).collect();
    std::fs::write(&file, pcap(&records)).unwrap();
    let reg = registry(&[packets_row(
        "fake_pk",
        &file,
        &["--pcap-after-eof", "--pcap-interval-ms", "100"],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_LINES", r#"{"text":"up","n":1}"#),
        ("FAKE_AFTER_BYTES", "0"),
    ]);
    let mut r = start_with(stage, "fake_pk", true);
    let mut rx = r.bus.subscribe(r.packets.as_ref().unwrap()).unwrap();
    next_event(&mut r.rx_out, 10).await.expect("an event");
    send(&r.tx, 4, 480, 48_000);
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    let mut got = Vec::new();
    while let Ok(f) = rx.try_recv() {
        match f.payload {
            Payload::Packet { data, .. } => got.push(data.to_vec()),
            other => panic!("expected a packet, got {:?}", other.kind()),
        }
    }
    assert_eq!(got, records);
}

#[tokio::test]
async fn packets_are_not_built_with_nobody_reading() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("p.pcap");
    let records: Vec<Vec<u8>> = (0u8..30).map(|i| vec![i; 4]).collect();
    std::fs::write(&file, pcap(&records)).unwrap();
    let reg = registry(&[packets_row(
        "fake_pk",
        &file,
        &["--pcap-interval-ms", "100"],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_LINES", r#"{"text":"up","n":1}"#),
        ("FAKE_AFTER_BYTES", "0"),
    ]);
    let mut r = start_with(stage, "fake_pk", true);
    // The program is up once its line arrives; nobody reads its packets for 300 ms.
    next_event(&mut r.rx_out, 10).await.expect("an event");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut rx = r.bus.subscribe(r.packets.as_ref().unwrap()).unwrap();
    let mut got = Vec::new();
    for _ in 0..3 {
        let f = next_packet(&mut rx, 10).await.expect("a packet");
        match f.payload {
            Payload::Packet { data, .. } => got.push(data[0]),
            other => panic!("expected a packet, got {:?}", other.kind()),
        }
    }
    // The framing was kept while nobody read: the records follow on, whole.
    assert!(
        got[0] > 0,
        "records written before the subscription arrived: {got:?}"
    );
    assert_eq!(got, [got[0], got[0] + 1, got[0] + 2]);
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

#[tokio::test]
async fn a_packet_port_that_never_opens_is_noted_and_events_go_on() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("p.pcap");
    std::fs::write(&file, pcap(&[])).unwrap();
    let reg = registry(&[packets_row("fake_pk", &file, &["--pcap-refuse"])]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_LINES", r#"{"text":"on","n":1}"#),
        ("FAKE_AFTER_BYTES", "0"),
    ]);
    let mut r = start_with(stage, "fake_pk", true);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["summary"], "on #1", "{v}");
    let note = packets_note(&r, Duration::from_secs(6)).await;
    assert_eq!(
        note.as_deref(),
        Some(
            format!(
                "{} did not open its packet port",
                fake("fake_lines").display()
            )
            .as_str()
        )
    );
    assert!(!r.handle.is_finished(), "the job goes on");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// A job on `packets_row` whose fake closes its packet connection after `close_after`
/// records, writing `cut` bytes of the next first; a line at once and one per input frame
/// (480 cs16 samples are 1 920 bytes). Answers the run, its packet receiver, and the
/// records it was given.
fn closing_packets_job(dir: &Path, close_after: &str, cut: &str) -> (Running, Vec<Vec<u8>>) {
    let file = dir.join("p.pcap");
    let records: Vec<Vec<u8>> = (0u8..3).map(|i| vec![0x8d, i, 0xa5, i, 0x5a]).collect();
    std::fs::write(&file, pcap(&records)).unwrap();
    let reg = registry(&[packets_row(
        "fake_pk",
        &file,
        &["--pcap-close-after", close_after, "--pcap-cut-bytes", cut],
    )]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_LINES", r#"{"text":"on","n":1}"#),
        ("FAKE_AFTER_BYTES", "0"),
        ("FAKE_REPEAT_BYTES", "1920"),
    ]);
    (start_with(stage, "fake_pk", true), records)
}

#[tokio::test]
async fn a_packet_port_closed_mid_job_is_noted_and_events_go_on() {
    let dir = tempfile::tempdir().unwrap();
    let (mut r, records) = closing_packets_job(dir.path(), "2", "0");
    let mut rx = r.bus.subscribe(r.packets.as_ref().unwrap()).unwrap();
    next_event(&mut r.rx_out, 10).await.expect("an event");
    for want in &records[..2] {
        let f = next_packet(&mut rx, 10).await.expect("a packet");
        match f.payload {
            Payload::Packet { data, .. } => assert_eq!(&data[..], &want[..]),
            other => panic!("expected a packet, got {:?}", other.kind()),
        }
    }
    let note = packets_note(&r, Duration::from_secs(6)).await;
    assert_eq!(
        note.as_deref(),
        Some(format!("{} closed its packet output", fake("fake_lines").display()).as_str())
    );
    assert!(!r.handle.is_finished(), "the job goes on");
    while r.rx_out.try_recv().is_ok() {}
    send(&r.tx, 2, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("an event after the note");
    assert_eq!(v["summary"], "on #1", "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

#[tokio::test]
async fn a_stream_cut_mid_record_names_the_partial_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let (mut r, _) = closing_packets_job(dir.path(), "1", "10");
    let _rx = r.bus.subscribe(r.packets.as_ref().unwrap()).unwrap();
    next_event(&mut r.rx_out, 10).await.expect("an event");
    let note = packets_note(&r, Duration::from_secs(6)).await;
    assert_eq!(
        note.as_deref(),
        Some(
            format!(
                "{} closed its packet output (10 bytes of a partial record)",
                fake("fake_lines").display()
            )
            .as_str()
        )
    );
    assert!(!r.handle.is_finished(), "the job goes on");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// A program that ends with its input closes its packet output too: no note.
#[tokio::test]
async fn a_packet_output_closed_by_the_programs_own_end_is_not_noted() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("p.pcap");
    std::fs::write(&file, pcap(&[vec![1, 2, 3]])).unwrap();
    let reg = registry(&[packets_row("fake_pk", &file, &[])]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_LINES", r#"{"text":"on","n":1}"#),
        ("FAKE_AFTER_BYTES", "0"),
    ]);
    let mut r = start_with(stage, "fake_pk", true);
    let mut rx = r.bus.subscribe(r.packets.as_ref().unwrap()).unwrap();
    next_event(&mut r.rx_out, 10).await.expect("an event");
    next_packet(&mut rx, 10).await.expect("a packet");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    let notes = r.notes.lock().unwrap().clone();
    assert!(
        notes.iter().all(|n| n["external"]["packets"].is_null()),
        "{notes:?}"
    );
}

#[tokio::test]
async fn a_stream_that_is_not_pcap_is_noted_once() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("p.pcap");
    std::fs::write(&file, "OFF\n").unwrap();
    let reg = registry(&[packets_row("fake_pk", &file, &[])]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_LINES", "this is not json\n{\"text\":\"ok\",\"n\":1}"),
        ("FAKE_AFTER_BYTES", "0"),
    ]);
    let mut r = start_with(stage, "fake_pk", true);
    let _rx = r.bus.subscribe(r.packets.as_ref().unwrap()).unwrap();
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["summary"], "ok #1", "{v}");
    let note = packets_note(&r, Duration::from_secs(6))
        .await
        .expect("a packets note");
    assert!(note.starts_with("not a pcap stream"), "{note}");
    send(&r.tx, 4, 480, 48_000);
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    // One reason, noted once: a later note carries it only beside a changed unparsed count.
    let notes = r.notes.lock().unwrap().clone();
    let carrying: Vec<&Value> = notes
        .iter()
        .filter(|n| !n["external"]["packets"].is_null())
        .collect();
    assert!(
        carrying
            .iter()
            .all(|n| n["external"]["packets"] == json!(note)),
        "{notes:?}"
    );
    assert!(
        (1..=2).contains(&carrying.len()),
        "noted once, then at most beside the unparsed count: {notes:?}"
    );
    // The unparsed count and the packets reason sit side by side.
    let cx = r.context.lock().unwrap().clone();
    assert_eq!(cx["external"]["unparsed"], 1, "{cx}");
    assert_eq!(cx["external"]["packets"], json!(note), "{cx}");
}

/// A row with its events on tcp (`$port`) and its packets on stdout, `fake_lines`
/// writing `file` there (SIGPIPE at its default), with `extra` args.
fn stdout_packets_row(id: &str, file: &Path, extra: &[&str]) -> Value {
    let file = file.display().to_string();
    let mut args = vec!["--port", "$port", "--pcap-stdout", "--pcap-file", &file];
    args.extend(extra);
    let mut r = row(
        id,
        &fake("fake_lines"),
        &args,
        "cs16",
        48_000,
        "stdin",
        "tcp",
        "json_lines",
        "{text} #{n}",
        json!({"text": {"type": "string"}, "n": {"type": "integer"}}),
    );
    r["decoder"]["packets"] = json!({
        "via": "stdout", "port": null, "parser": "pcap",
        "link_types": {"147": "mode_s"}
    });
    r
}

#[tokio::test]
async fn packets_on_stdout_reach_the_packet_output() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("p.pcap");
    let records: Vec<Vec<u8>> = (0u8..3).map(|i| vec![0x8d, i, 0x5a]).collect();
    std::fs::write(&file, pcap(&records)).unwrap();
    let reg = registry(&[stdout_packets_row("fake_pk", &file, &[])]);
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_VIA", "tcp:--port"),
        ("FAKE_LINES", r#"{"text":"hi","n":1}"#),
    ]);
    let mut r = start_with(stage, "fake_pk", true);
    let mut rx = r.bus.subscribe(r.packets.as_ref().unwrap()).unwrap();
    send(&r.tx, 4, 480, 48_000);
    for want in &records {
        let f = next_packet(&mut rx, 10).await.expect("a packet");
        match f.payload {
            Payload::Packet { link_type, data } => {
                assert_eq!(link_type, zeta_core::stream::LinkType::ModeS);
                assert_eq!(&data[..], &want[..]);
            }
            other => panic!("expected a packet, got {:?}", other.kind()),
        }
    }
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["summary"], "hi #1", "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// A stream the parser refuses is noted, then read to its end and thrown away: a program
/// still writing to it is never cut off (a closed pipe would kill it with SIGPIPE).
#[tokio::test]
async fn a_bad_packet_stream_on_stdout_is_drained_and_the_job_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("p.pcap");
    std::fs::write(&file, "OFF\n").unwrap();
    let reg = registry(&[stdout_packets_row(
        "fake_pk",
        &file,
        &["--pcap-again-ms", "1500"],
    )]);
    // A line at once, then one per input frame (480 cs16 samples are 1 920 bytes).
    let stage = ExternalDecodeStage::new(Arc::new(reg)).with_env([
        ("FAKE_VIA", "tcp:--port"),
        ("FAKE_LINES", r#"{"text":"on","n":1}"#),
        ("FAKE_AFTER_BYTES", "0"),
        ("FAKE_REPEAT_BYTES", "1920"),
    ]);
    let mut r = start_with(stage, "fake_pk", true);
    next_event(&mut r.rx_out, 10).await.expect("an event");
    let note = packets_note(&r, Duration::from_secs(6))
        .await
        .expect("a packets note");
    assert!(note.starts_with("not a pcap stream"), "{note}");
    // The fake goes on writing to stdout for 1.5 s.
    tokio::time::sleep(Duration::from_millis(1_800)).await;
    if r.handle.is_finished() {
        panic!("the job ended: {:?}", r.handle.await.unwrap());
    }
    while r.rx_out.try_recv().is_ok() {}
    send(&r.tx, 2, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("an event after the note");
    assert_eq!(v["summary"], "on #1", "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

// The vectors in tests/data are SYNTHETIC: built by hand to the shape of the upstream
// formatters (dumpvdl2, dumphfdl, libacars), with invented values, until off-air
// fixtures replace them.
fn data(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name)
}

fn vector(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(data(name)).unwrap()).unwrap()
}

/// The vdl2 row's `decoder.output.fields` map.
fn vdl2_map() -> Value {
    let tags = "/vdl2/avlc/acars/arinc622/adsc/tags";
    let first = |leaf: &str| {
        json!([
            format!("{tags}/0/basic_report/{leaf}"),
            format!("{tags}/1/basic_report/{leaf}"),
            format!("{tags}/0/emerg_basic_report/{leaf}")
        ])
    };
    json!({
        "icao": "/vdl2/avlc/src/addr",
        "addr_type": "/vdl2/avlc/src/type",
        "status": "/vdl2/avlc/src/status",
        "dst": "/vdl2/avlc/dst/addr",
        "frame_type": "/vdl2/avlc/frame_type",
        "reg": {"pointers": ["/vdl2/avlc/acars/reg"], "trim": "."},
        "flight": "/vdl2/avlc/acars/flight",
        "label": "/vdl2/avlc/acars/label",
        "msg_num": "/vdl2/avlc/acars/msg_num",
        "ack": "/vdl2/avlc/acars/ack",
        "text": "/vdl2/avlc/acars/msg_text",
        "crc_ok": "/vdl2/avlc/acars/crc_ok",
        "lat": first("lat"),
        "lon": first("lon"),
        "alt_ft": first("alt"),
        "sig_level": "/vdl2/sig_level",
        "noise_level": "/vdl2/noise_level"
    })
}

fn field_map(v: Value) -> std::collections::BTreeMap<String, zeta_core::modes::FieldPath> {
    serde_json::from_value(v).unwrap()
}

/// The vdl2 row's `derive`: an aircraft's text position report fills an empty fix.
fn vdl2_derive() -> Value {
    json!([{
        "when": {"addr_type": "Aircraft"},
        "from": "text",
        "extract": "acars_position",
        "into": {"lat": "lat", "lon": "lon", "alt_ft": "alt_ft"}
    }])
}

/// A program row printing the lines of `lines` through `fake_lines`; with `map` (the
/// vdl2 one) its schema lists every mapped field, and the position and derive are the
/// vdl2 ones.
fn mapped_row(id: &str, lines: &str, map: Option<Value>) -> Value {
    let lines = data(lines).display().to_string();
    let mut props = serde_json::Map::new();
    for k in map.iter().flat_map(|m| m.as_object().unwrap().keys()) {
        props.insert(
            k.clone(),
            json!({"type": ["string", "number", "boolean", "null"]}),
        );
    }
    let mut r = row(
        id,
        &fake("fake_lines"),
        &["--lines-file", &lines],
        "cs16",
        48_000,
        "stdin",
        "stdout",
        "json_lines",
        "line",
        Value::Object(props),
    );
    if let Some(m) = map {
        r["decoder"]["output"]["fields"] = m;
        r["position"] = json!({"lat": "lat", "lon": "lon", "alt_m": "alt_ft", "alt_unit": "ft"});
        r["derive"] = vdl2_derive();
    }
    r
}

#[test]
fn apply_fields_takes_the_first_present_pointer_and_copies_values_as_they_are() {
    let map = field_map(vdl2_map());
    let line = vector("dumpvdl2-adsc.json");
    let ev = zeta_ext::apply_fields(&map, &line);
    assert_eq!(ev["icao"], "7C0000");
    assert_eq!(ev["reg"], "VH-ZET", "the leading dot is trimmed");
    assert_eq!(line["vdl2"]["avlc"]["acars"]["reg"], ".VH-ZET");
    assert_eq!(ev["flight"], "ZET1");
    assert_eq!(ev["text"], "/BNECAYA.ADS.VH-ZET0712...");
    assert_eq!(ev["lat"], json!(-27.38));
    assert_eq!(ev["lon"], json!(153.12));
    assert_eq!(ev["alt_ft"], json!(37000));
    assert_eq!(ev["crc_ok"], json!(true));
    assert_eq!(ev["sig_level"], json!(-21.512345));
    assert!(ev.get("vdl2").is_none(), "{ev}");
    let one = field_map(json!({"avlc": "/vdl2/avlc/src", "gone": "/vdl2/nope"}));
    let ev = zeta_ext::apply_fields(&one, &line);
    assert_eq!(ev["avlc"]["type"], "Aircraft", "an object is copied");
    assert!(ev.get("gone").is_none(), "{ev}");
    let trim = field_map(json!({
        "f": {"pointers": ["/f"], "trim": " "},
        "n": {"pointers": ["/n"], "trim": " "}
    }));
    let ev = zeta_ext::apply_fields(&trim, &json!({"f": "ZET1  ", "n": 5}));
    assert_eq!(ev["f"], "ZET1");
    assert_eq!(ev["n"], 5);
}

/// The joined form of `output.fields`: each pointer's value as text (a number without a
/// trailing `.0`), the parts joined with `sep`. A missing or null part is left out; with
/// every part missing the field is absent, so the event has no subject.
#[test]
fn joined_field_paths_join_their_parts_as_text() {
    let map = field_map(json!({"key": {"join": ["/model", "/id"], "sep": ":"}}));
    // A numeric id of 17.0 reads 17, so one model's key is Acme-TH:17.
    let ev = zeta_ext::apply_fields(&map, &json!({"model": "Acme-TH", "id": 17.0}));
    assert_eq!(ev["key"], "Acme-TH:17", "{ev}");
    // Another model sharing the id gives another key: Other-Rain:17.
    let ev = zeta_ext::apply_fields(&map, &json!({"model": "Other-Rain", "id": 17}));
    assert_eq!(ev["key"], "Other-Rain:17", "{ev}");
    // A missing id gives the model alone.
    let ev = zeta_ext::apply_fields(&map, &json!({"model": "Acme-TH"}));
    assert_eq!(ev["key"], "Acme-TH", "{ev}");
    // A null part is left out like a missing one.
    let ev = zeta_ext::apply_fields(&map, &json!({"model": "Acme-TH", "id": null}));
    assert_eq!(ev["key"], "Acme-TH", "{ev}");
    // Both missing: the field is there as null, so the event has no subject.
    let ev = zeta_ext::apply_fields(&map, &json!({"n": 1}));
    assert_eq!(
        ev.get("key"),
        Some(&serde_json::Value::Null),
        "a null field, not an absent one: {ev}"
    );
    // A fractional number keeps its decimals, and `sep` is any text.
    let map = field_map(json!({"key": {"join": ["/id", "/ver"], "sep": "-"}}));
    let ev = zeta_ext::apply_fields(&map, &json!({"id": 17.5, "ver": "b"}));
    assert_eq!(ev["key"], "17.5-b", "{ev}");
    // A whole float loses its `.0` wherever whole floats begin to skip (2^53), so it
    // matches the integer spelling however JSON wrote it.
    let map = field_map(json!({"key": {"join": ["/id"], "sep": "-"}}));
    let ev = zeta_ext::apply_fields(&map, &json!({"id": 9007199254740992.0}));
    assert_eq!(ev["key"], "9007199254740992", "{ev}");
    let ev = zeta_ext::apply_fields(&map, &json!({"id": 9223372036854775808.0}));
    assert_eq!(ev["key"], "9223372036854775808", "{ev}");
    // An integer JSON holds as one keeps its own spelling, whatever its size.
    let ev = zeta_ext::apply_fields(&map, &json!({"id": 9223372036854775809u64}));
    assert_eq!(ev["key"], "9223372036854775809", "{ev}");
}

/// The shipped `ism_decode` row passes a weather sensor's readings through: rtl_433's line
/// for a sensor with a low battery, in the Celsius its `-C si` asks for.
#[test]
fn the_ism_row_carries_a_weather_sensors_readings() {
    let row: Value = serde_json::from_str(include_str!("../../../modes/ism_decode.json")).unwrap();
    let args = row["decoder"]["args"].as_array().unwrap();
    assert!(
        args.windows(2).any(|w| w[0] == "-C" && w[1] == "si"),
        "{args:?}"
    );
    let map = field_map(row["decoder"]["output"]["fields"].clone());
    let ev = zeta_ext::apply_fields(
        &map,
        &json!({"model": "Ambientweather-F007TH", "id": 42, "channel": 1, "battery_ok": 0,
                "temperature_C": 25.444, "humidity": 40}),
    );
    assert_eq!(ev["device"], "Ambientweather-F007TH 42", "{ev}");
    assert_eq!(ev["temperature_c"], 25.444, "{ev}");
    assert_eq!(ev["humidity"], 40, "{ev}");
    assert_eq!(ev["battery_ok"], 0, "{ev}");
}

/// The shipped `meters_decode` row reads each message type rtlamr writes: the meter's id,
/// the message type, the ERT type and the consumption, wherever that type's `Message`
/// keeps them. The lines are rtlamr's JSON form with made-up meters.
#[test]
fn the_meters_row_reads_every_message_type() {
    let row: Value =
        serde_json::from_str(include_str!("../../../modes/meters_decode.json")).unwrap();
    let map = field_map(row["decoder"]["output"]["fields"].clone());
    let cases = [
        (
            json!({"Type": "SCM", "Message": {"ID": 12345678, "Type": 7, "TamperPhy": 0,
                   "TamperEnc": 0, "Consumption": 123456, "ChecksumVal": 1}}),
            (12345678, 7, 123456),
        ),
        (
            json!({"Type": "SCM+", "Message": {"FrameSync": 5795, "ProtocolID": 30,
                   "EndpointType": 156, "EndpointID": 23456789, "Consumption": 2345,
                   "Tamper": 0, "PacketCRC": 1}}),
            (23456789, 156, 2345),
        ),
        (
            json!({"Type": "IDM", "Message": {"ERTType": 7, "ERTSerialNumber": 12345678,
                   "LastConsumptionCount": 123457}}),
            (12345678, 7, 123457),
        ),
        (
            json!({"Type": "NetIDM", "Message": {"ERTType": 8, "ERTSerialNumber": 34567890,
                   "LastConsumption": 4567, "LastConsumptionNet": 4000}}),
            (34567890, 8, 4567),
        ),
        (
            json!({"Type": "R900", "Message": {"ID": 1234567890u32, "Consumption": 5678,
                   "Leak": 0}}),
            (1234567890, -1, 5678),
        ),
    ];
    for (line, (meter, ert_type, consumption)) in cases {
        let ev = zeta_ext::apply_fields(&map, &line);
        assert_eq!(ev["type"], line["Type"], "{ev}");
        assert_eq!(ev["meter"], meter, "{ev}");
        assert_eq!(ev["consumption"], consumption, "{ev}");
        match ert_type {
            // R900 names no ERT type.
            -1 => assert!(ev["ert_type"].is_null(), "{ev}"),
            t => assert_eq!(ev["ert_type"], t, "{ev}"),
        }
    }
}

#[test]
fn a_joined_part_takes_the_first_pointer_that_resolves() {
    // An entry of `join` is one pointer or a list of them, the first that resolves to a
    // non-null value giving that part: `ism_decode`'s device key, the model and the id,
    // else the model and the channel.
    let map = field_map(json!({"key": {"join": ["/model", ["/id", "/channel"]], "sep": " "}}));
    // An id wins over the channel, so one multichannel remote is one device.
    let ev = zeta_ext::apply_fields(
        &map,
        &json!({"model": "Proove-Security", "id": 42, "channel": 2}),
    );
    assert_eq!(ev["key"], "Proove-Security 42", "{ev}");
    let ev = zeta_ext::apply_fields(
        &map,
        &json!({"model": "Proove-Security", "id": 42, "channel": 1}),
    );
    assert_eq!(ev["key"], "Proove-Security 42", "{ev}");
    // No id: the channel is the device's second part.
    let ev = zeta_ext::apply_fields(&map, &json!({"model": "Acurite-Tower", "channel": "B"}));
    assert_eq!(ev["key"], "Acurite-Tower B", "{ev}");
    // A null id falls through to the channel, as a null part is left out.
    let ev = zeta_ext::apply_fields(
        &map,
        &json!({"model": "Acurite-Tower", "id": null, "channel": 3}),
    );
    assert_eq!(ev["key"], "Acurite-Tower 3", "{ev}");
    // Neither: the model alone.
    let ev = zeta_ext::apply_fields(&map, &json!({"model": "Acurite-Tower"}));
    assert_eq!(ev["key"], "Acurite-Tower", "{ev}");
    // Plain-string parts read exactly as before.
    let map = field_map(json!({"key": {"join": ["/model", "/id"], "sep": " "}}));
    let ev = zeta_ext::apply_fields(
        &map,
        &json!({"model": "Proove-Security", "id": 42, "channel": 2}),
    );
    assert_eq!(ev["key"], "Proove-Security 42", "{ev}");
    let ev = zeta_ext::apply_fields(&map, &json!({"model": "Acurite-Tower", "channel": 2}));
    assert_eq!(ev["key"], "Acurite-Tower", "{ev}");
}

#[test]
fn a_mapped_line_without_the_listed_tag_has_no_position() {
    let reg = registry(&[mapped_row("m_xid", "dumpvdl2-xid.json", Some(vdl2_map()))]);
    let fields = zeta_ext::apply_fields(&field_map(vdl2_map()), &vector("dumpvdl2-xid.json"));
    assert_eq!(fields["icao"], "7C0000");
    for k in ["reg", "lat", "lon"] {
        assert!(fields.get(k).is_none(), "{k} in {fields}");
    }
    let ev =
        zeta_core::modes::summary::envelope(&reg.get("m_xid").unwrap().row, "dumpvdl2", 1, fields);
    assert_eq!(ev["icao"], "7C0000");
    assert!(ev.get("position").is_none(), "{ev}");
}

#[test]
fn a_non_numeric_fix_is_no_position() {
    let reg = registry(&[mapped_row("m_na", "dumpvdl2-adsc.json", Some(vdl2_map()))]);
    let mut line = vector("dumpvdl2-adsc.json");
    line["vdl2"]["avlc"]["acars"]["arinc622"]["adsc"]["tags"][0]["basic_report"]["lat"] =
        json!("n/a");
    let fields = zeta_ext::apply_fields(&field_map(vdl2_map()), &line);
    let ev =
        zeta_core::modes::summary::envelope(&reg.get("m_na").unwrap().row, "dumpvdl2", 1, fields);
    assert_eq!(ev["icao"], "7C0000");
    assert!(ev.get("position").is_none(), "{ev}");
}

/// `line` through the vdl2 map and the envelope of the vdl2-shaped row `id`.
fn vdl2_event(id: &str, lines: &str, line: &Value) -> Value {
    let reg = registry(&[mapped_row(id, lines, Some(vdl2_map()))]);
    let fields = zeta_ext::apply_fields(&field_map(vdl2_map()), line);
    zeta_core::modes::summary::envelope(&reg.get(id).unwrap().row, "dumpvdl2", 1, fields)
}

#[test]
fn a_text_position_report_gives_a_position() {
    let line = vector("dumpvdl2-h1pos.json");
    let ev = vdl2_event("m_h1", "dumpvdl2-h1pos.json", &line);
    assert_eq!(ev["icao"], "7C0000", "{ev}");
    assert_eq!(ev["reg"], "VH-ZET", "{ev}");
    assert_eq!(ev["label"], "H1", "{ev}");
    let near = |v: &Value, want: f64| (v.as_f64().unwrap() - want).abs() < 0.001;
    assert!(near(&ev["lat"], -27.385), "{ev}");
    assert!(near(&ev["position"]["lat"], -27.385), "{ev}");
    assert!(near(&ev["position"]["lon"], 153.1183), "{ev}");
    assert_eq!(ev["alt_ft"], json!(16500), "{ev}");
    // 16 500 ft in metres.
    let alt_m = ev["position"]["alt_m"].as_f64().unwrap();
    assert!((alt_m - 5029.2).abs() < 0.5, "{ev}");
}

#[test]
fn a_ground_station_frame_is_not_parsed() {
    let mut line = vector("dumpvdl2-h1pos.json");
    line["vdl2"]["avlc"]["src"]["type"] = json!("Ground station");
    let ev = vdl2_event("m_gs", "dumpvdl2-h1pos.json", &line);
    assert_eq!(ev["addr_type"], "Ground station", "{ev}");
    assert!(ev["text"].as_str().unwrap().contains("POSS27231E153071"));
    for k in ["position", "lat", "lon", "alt_ft"] {
        assert!(ev.get(k).is_none(), "{k} in {ev}");
    }
}

#[test]
fn an_adsc_fix_wins_over_a_text_report() {
    let mut line = vector("dumpvdl2-adsc.json");
    line["vdl2"]["avlc"]["acars"]["msg_text"] = json!("POSN10000W020000,ALPHA,025131,300,BRAVO");
    // Control: without the ADS-C report the text parses, so only precedence keeps it out below.
    let mut text_only = line.clone();
    text_only["vdl2"]["avlc"]["acars"]
        .as_object_mut()
        .unwrap()
        .remove("arinc622");
    let ev = vdl2_event("m_text", "dumpvdl2-adsc.json", &text_only);
    assert_eq!(ev["lat"], json!(10.0), "{ev}");
    assert_eq!(ev["lon"], json!(-20.0), "{ev}");
    assert_eq!(ev["alt_ft"], json!(30000), "{ev}");
    let ev = vdl2_event("m_both", "dumpvdl2-adsc.json", &line);
    assert_eq!(ev["lat"], json!(-27.38), "{ev}");
    assert_eq!(ev["lon"], json!(153.12), "{ev}");
    assert_eq!(ev["alt_ft"], json!(37000), "{ev}");
    assert_eq!(ev["position"]["lat"], json!(-27.38), "{ev}");
}

#[test]
fn the_hfdl_list_form_keys_downlinks_and_uplinks_on_the_aircraft() {
    let map = field_map(json!({
        "icao": [
            "/hfdl/lpdu/src/ac_info/icao",
            "/hfdl/lpdu/dst/ac_info/icao",
            "/hfdl/lpdu/ac_info/icao"
        ],
        "gs_id": ["/hfdl/spdu/src/id", "/hfdl/lpdu/hfnpdu/gs/id"]
    }));
    // Downlink: the aircraft is the source; the station is the one the performance-data
    // PDU names (an LPDU's `src`/`dst` are both always present, so they cannot tell).
    let down = zeta_ext::apply_fields(&map, &vector("dumphfdl-downlink.json"));
    assert_eq!(down["icao"], "7C0000");
    assert_eq!(down["gs_id"], 4);
    // Uplink: the aircraft is the destination; the PDU names no station, so no `gs_id`.
    let up = zeta_ext::apply_fields(&map, &vector("dumphfdl-uplink.json"));
    assert_eq!(up["icao"], "7C0000");
    assert!(up.get("gs_id").is_none(), "{up}");
    // A squitter: no aircraft, its own station.
    let spdu = zeta_ext::apply_fields(&map, &vector("dumphfdl-spdu.json"));
    assert!(spdu.get("icao").is_none(), "{spdu}");
    assert_eq!(spdu["gs_id"], 4);
    // A logon PDU carries the aircraft's address directly on the LPDU.
    let logon = json!({"hfdl": {"lpdu": {"ac_info": {"icao": "7C0001"}}}});
    assert_eq!(zeta_ext::apply_fields(&map, &logon)["icao"], "7C0001");
}

#[tokio::test]
async fn a_row_with_fields_publishes_the_mapped_event_and_without_them_the_whole_object() {
    let reg = Arc::new(registry(&[
        mapped_row("m_with", "dumpvdl2-adsc.json", Some(vdl2_map())),
        mapped_row("m_without", "dumpvdl2-adsc.json", None),
    ]));
    let mut r = start(ExternalDecodeStage::new(reg.clone()), "m_with");
    send(&r.tx, 4, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["icao"], "7C0000", "{v}");
    assert_eq!(v["position"]["lat"], json!(-27.38), "{v}");
    assert!(v.get("vdl2").is_none(), "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));

    let mut r = start(ExternalDecodeStage::new(reg), "m_without");
    send(&r.tx, 4, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["vdl2"]["avlc"]["src"]["addr"], "7C0000", "{v}");
    assert!(v.get("icao").is_none(), "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// A row running `fake_files` (see its docs), with `files` and the arguments `args`.
fn files_row(id: &str, input_via: &str, args: &[&str], files: Value) -> Value {
    let mut r = row(
        id,
        &fake("fake_files"),
        args,
        "cs8",
        48_000,
        input_via,
        "stdout",
        "json_lines",
        "{text} #{n}",
        json!({"text": {"type": "string"}, "n": {"type": "integer"}}),
    );
    r["decoder"]["files"] = files;
    r
}

/// A program's files are written into its run directory before it starts: the bodies with
/// `$center_hz` and `$rate_hz` filled in, mode 0600 in a 0700 directory, and the run
/// directory is gone when the run ends.
#[tokio::test]
async fn program_files_are_written_into_the_run_directory() {
    let reg = Arc::new(registry(&[files_row(
        "fake_files",
        "stdin",
        &["--file", "$file.conf", "--out", "$out_dir"],
        json!([{"name": "conf", "body": "center=$center_hz rate=$rate_hz\n"}]),
    )]));
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("state").join("run");
    let stage = ExternalDecodeStage::new(reg).with_run_dir(&run_dir);
    let mut r = start(stage, "fake_files");
    send(&r.tx, 2, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(v["text"], "center=144800000 rate=48000\n", "{v}");
    assert_eq!(v["file_mode"], "0600", "{v}");
    assert_eq!(v["files_dir_mode"], "0700", "{v}");
    assert_eq!(v["out_dir_is_dir"], true, "{v}");
    assert_eq!(v["out_dir_writable"], true, "{v}");
    assert_eq!(v["out_dir_mode"], "0700", "{v}");
    let run = PathBuf::from(v["run"].as_str().unwrap());
    assert!(
        run.starts_with(&run_dir),
        "{} not under {}",
        run.display(),
        run_dir.display()
    );
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    assert_eq!(
        std::fs::read_dir(&run_dir).unwrap().count(),
        0,
        "run directory left behind"
    );
}

/// Plan 56, task 28b: a program's block may carry a launcher, one of its files run
/// through `sh` in place of the program, with the program's path and the block's
/// arguments as its own. The working directory is the run's own `work`, and the
/// block's program is what a failure names.
mod launch {
    use super::*;

    /// A row `id` running `fake_files` through the launcher `body` carries — the
    /// block's file `launch` — beside `files`, with `args`.
    fn launch_row(id: &str, args: &[&str], files: Value, body: &str) -> Value {
        let mut fs = files.as_array().cloned().unwrap_or_default();
        fs.push(json!({"name": "launch", "body": body}));
        let mut r = files_row(id, "stdin", args, json!(fs));
        r["decoder"]["launch"] = "launch".into();
        r
    }

    /// A launcher that writes its `marker`, exports `LAUNCHED` and hands the program
    /// the arguments it was given.
    const LAUNCHER: &str = ": > marker\nexport LAUNCHED=1\nexec \"$$@\"\n";

    /// The program runs in the run's own `work` directory, through a launcher that
    /// wrote its `marker` there and exported its variable, with the block's own
    /// arguments. The directory is gone when the run ends, with the run's.
    #[tokio::test]
    async fn a_launcher_runs_the_program_in_the_runs_own_work_directory() {
        let reg = Arc::new(registry(&[launch_row(
            "fake_files",
            &["--file", "$file.launch", "--out", "$out_dir"],
            json!([{"name": "conf", "body": "in\n"}]),
            LAUNCHER,
        )]));
        let dir = tempfile::tempdir().unwrap();
        let run_dir = dir.path().join("run");
        let stage = ExternalDecodeStage::new(reg).with_run_dir(&run_dir);
        let mut r = start(stage, "fake_files");
        send(&r.tx, 1, 480, 48_000);
        let v = next_event(&mut r.rx_out, 10).await.expect("an event");
        let run = PathBuf::from(v["run"].as_str().unwrap());
        assert_eq!(v["cwd"], run.join("work").display().to_string(), "{v}");
        assert_eq!(v["cwd_mode"], "0700", "{v}");
        assert_eq!(v["marker"], true, "{v}");
        assert_eq!(v["launched"], "1", "{v}");
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
        assert_eq!(
            std::fs::read_dir(&run_dir).unwrap().count(),
            0,
            "run directory left behind"
        );
    }

    /// A launcher's `$$` is a literal `$` the row asks for: `$$opt.x` in its body is
    /// the text `$opt.x` its program takes, never the run's unresolved `$opt.x`
    /// token, so the run is not failed on it.
    #[tokio::test]
    async fn a_launchers_escaped_dollar_is_not_an_unresolved_option() {
        let reg = Arc::new(registry(&[launch_row(
            "fake_files",
            &["--file", "$file.launch"],
            json!([]),
            "text=$$opt.x\nexec \"$$@\"\n",
        )]));
        let dir = tempfile::tempdir().unwrap();
        let stage = ExternalDecodeStage::new(reg).with_run_dir(dir.path().join("run"));
        let mut r = start(stage, "fake_files");
        send(&r.tx, 1, 480, 48_000);
        let v = next_event(&mut r.rx_out, 10).await.expect("an event");
        assert_eq!(v["text"], "text=$opt.x\nexec \"$@\"\n", "{v}");
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    }

    /// The program is the fake itself, not `sh`: the failure a fake that exits 3
    /// makes through a launcher names the fake, as it does without one.
    #[tokio::test]
    async fn a_fake_that_exits_3_through_a_launcher_names_the_fake() {
        let reg = Arc::new(registry(&[launch_row(
            "fake_files",
            &["--file", "$file.conf"],
            json!([{"name": "conf", "body": "exit=3\n"}]),
            LAUNCHER,
        )]));
        let dir = tempfile::tempdir().unwrap();
        let stage = ExternalDecodeStage::new(reg).with_run_dir(dir.path().join("run"));
        let mut r = start(stage, "fake_files");
        send(&r.tx, 1, 480, 48_000);
        next_event(&mut r.rx_out, 10).await.expect("an event");
        drop(r.tx);
        match result_within(r.handle, 10).await {
            Err(StageError::Failed(m)) => {
                assert!(m.contains("fake_files exited with 3"), "{m}");
                assert!(!m.contains("sh exited"), "{m}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    /// A launcher of `exit 7` fails the job, the status in the text.
    #[tokio::test]
    async fn a_launcher_that_exits_fails_the_job() {
        let reg = Arc::new(registry(&[launch_row(
            "fake_files",
            &["--file", "$file.conf"],
            json!([{"name": "conf", "body": "in\n"}]),
            "exit 7\n",
        )]));
        let dir = tempfile::tempdir().unwrap();
        let stage = ExternalDecodeStage::new(reg).with_run_dir(dir.path().join("run"));
        let r = start(stage, "fake_files");
        send(&r.tx, 1, 480, 48_000);
        match result_within(r.handle, 10).await {
            Err(StageError::Failed(m)) => {
                assert!(m.contains("exited with 7"), "{m}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    /// A launcher that does not `exec` — it starts the program and waits — is still
    /// stopped with its program, the stop's kill reaching the whole group.
    #[tokio::test]
    async fn a_launcher_that_does_not_exec_is_stopped_with_its_program() {
        let reg = Arc::new(registry(&[launch_row(
            "fake_files",
            &["--file", "$file.conf"],
            json!([{"name": "conf", "body": "in\n"}]),
            "\"$$@\"\n",
        )]));
        let dir = tempfile::tempdir().unwrap();
        let stage = ExternalDecodeStage::new(reg).with_run_dir(dir.path().join("run"));
        let mut r = start(stage, "fake_files");
        send(&r.tx, 1, 480, 48_000);
        let v = next_event(&mut r.rx_out, 10).await.expect("an event");
        let (pid, ppid) = (
            v["pid"].as_u64().expect("the pid"),
            v["ppid"].as_u64().expect("the launcher's pid"),
        );
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        until("the launcher is gone", || !alive(ppid)).await;
        until("the program is gone", || !alive(pid)).await;
    }

    /// Set in the re-run of [`a_program_found_through_a_relative_path_entry`] whose
    /// working directory holds the program its `PATH` names relative.
    const RELATIVE_CHILD: &str = "ZETA_EXTERNAL_RELATIVE_PATH_CHILD";

    /// A program found through a relative `PATH` entry — `.` on it, the entry won by a
    /// program in the node's own directory — runs through its launcher: the path the
    /// node hands the launcher is absolute, so it still names the program in the run's
    /// `work` directory the launcher runs in. The re-run is the child itself, whose
    /// `PATH` and working directory the parent set (no `set_var` in a threaded test).
    #[tokio::test]
    async fn a_program_found_through_a_relative_path_entry() {
        if std::env::var_os(RELATIVE_CHILD).is_none() {
            let dir = tempfile::tempdir().unwrap();
            for f in ["fake_files", "fake_files.py"] {
                std::fs::copy(fake(f), dir.path().join(f)).unwrap();
            }
            let path = std::env::var_os("PATH").unwrap_or_default();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "launch::a_program_found_through_a_relative_path_entry",
                    "--test-threads=1",
                    "--nocapture",
                ])
                .env(RELATIVE_CHILD, "1")
                .env("PATH", format!(".:{path}", path = path.to_string_lossy()))
                .current_dir(dir.path())
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            assert!(
                out.status.success(),
                "{text}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(text.contains("1 passed"), "{text}");
            return;
        }
        // The child: its own directory on `PATH` first, so the row's program — a
        // name, not a path — is found in it, relatively.
        let mut row = launch_row(
            "fake_files",
            &["--file", "$file.conf"],
            json!([{"name": "conf", "body": "in\n"}]),
            LAUNCHER,
        );
        row["decoder"]["programs"] = json!(["fake_files"]);
        let reg = Arc::new(registry(&[row]));
        let dir = tempfile::tempdir().unwrap();
        let stage = ExternalDecodeStage::new(reg).with_run_dir(dir.path().join("run"));
        let mut r = start(stage, "fake_files");
        send(&r.tx, 1, 480, 48_000);
        let v = next_event(&mut r.rx_out, 10).await.expect("an event");
        assert!(
            v["cwd"].as_str().unwrap().ends_with("work"),
            "the program runs in its work directory: {v}"
        );
        assert_eq!(v["launched"], "1", "{v}");
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    }

    /// A block without `launch` runs in the node's own working directory, as before.
    #[tokio::test]
    async fn a_block_without_launch_runs_in_the_nodes_own_directory() {
        let reg = Arc::new(registry(&[files_row(
            "fake_files",
            "stdin",
            &["--file", "$file.conf"],
            json!([{"name": "conf", "body": "in\n"}]),
        )]));
        let dir = tempfile::tempdir().unwrap();
        let stage = ExternalDecodeStage::new(reg).with_run_dir(dir.path().join("run"));
        let mut r = start(stage, "fake_files");
        send(&r.tx, 1, 480, 48_000);
        let v = next_event(&mut r.rx_out, 10).await.expect("an event");
        assert_eq!(
            v["cwd"],
            std::env::current_dir().unwrap().display().to_string(),
            "{v}"
        );
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    }
}

#[tokio::test]
async fn a_port_named_only_in_a_file_body_is_allocated() {
    let reg = Arc::new(registry(&[files_row(
        "fake_files",
        "stdin",
        &["--file", "$file.conf"],
        json!([{"name": "conf", "body": "port=$port\n"}]),
    )]));
    let dir = tempfile::tempdir().unwrap();
    let stage = ExternalDecodeStage::new(reg).with_run_dir(dir.path().join("run"));
    let mut r = start(stage, "fake_files");
    send(&r.tx, 1, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    let port = v["port"].as_u64().unwrap_or(0);
    assert!(port > 0 && port <= 65_535, "{v}");
    assert_eq!(v["port_free"], true, "the port the body names is free: {v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// `via: fifo` and files in one run: the pipe still carries the input, both files are
/// readable under their names, and `$out_dir` is a writable directory. A file named
/// `input` does not meet the pipe.
#[tokio::test]
async fn a_fifo_and_files_share_one_run_directory() {
    let reg = Arc::new(registry(&[files_row(
        "fake_fifo_files",
        "fifo",
        &[
            "--in",
            "$fifo",
            "--file",
            "$file.input",
            "--file",
            "$file.out",
            "--out",
            "$out_dir",
        ],
        json!([
            {"name": "input", "body": "a file named input\n"},
            {"name": "out", "body": "a file named out\n"}
        ]),
    )]));
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("run");
    let stage = ExternalDecodeStage::new(reg).with_run_dir(&run_dir);
    let mut r = start(stage, "fake_fifo_files");
    send(&r.tx, 2, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    assert_eq!(
        v["texts"],
        json!(["a file named input\n", "a file named out\n"]),
        "{v}"
    );
    assert_eq!(v["out_dir_is_dir"], true, "{v}");
    assert_eq!(v["out_dir_writable"], true, "{v}");
    drop(r.tx);
    // Two frames of 480 cs8 samples: 1920 bytes through the pipe.
    let end = next_event(&mut r.rx_out, 10)
        .await
        .expect("the input's end");
    assert_eq!(end["n"], 1920, "{end}");
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    assert_eq!(
        std::fs::read_dir(&run_dir).unwrap().count(),
        0,
        "run directory left behind"
    );
}

/// Substitution is one pass: a run directory that holds placeholder text (`$fifo`,
/// `$file.x`) reaches an argument literally, because the value is inserted and never
/// scanned again.
#[tokio::test]
async fn placeholder_text_in_a_run_directory_reaches_the_program_literally() {
    let reg = Arc::new(registry(&[json_row(
        "fake_fifo",
        "cs8",
        "fifo",
        &["--in", "$fifo"],
    )]));
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("a$fifo$file.x");
    let stage = ExternalDecodeStage::new(reg)
        .with_run_dir(&run_dir)
        .with_env([
            ("FAKE_LINES", r#"{"text":"{in}","n":{bytes}}"#),
            ("FAKE_AFTER_BYTES", "960"),
        ]);
    let mut r = start(stage, "fake_fifo");
    send(&r.tx, 1, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    let input = v["text"].as_str().unwrap();
    assert!(input.starts_with(run_dir.to_str().unwrap()), "{input}");
    assert!(input.ends_with("/input"), "{input}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// A file body fills each placeholder once: `$file.x.` is the file and a full stop, `$$HOME`
/// is a literal `$HOME`, and `$out_dir` is the output directory.
#[tokio::test]
async fn a_file_body_fills_each_placeholder_once() {
    let reg = Arc::new(registry(&[files_row(
        "fake_files",
        "stdin",
        &["--file", "$file.x", "--out", "$out_dir"],
        json!([{"name": "x", "body": "self=$file.x.\nlit=$$HOME\nout=$out_dir\n"}]),
    )]));
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("run");
    let stage = ExternalDecodeStage::new(reg).with_run_dir(&run_dir);
    let mut r = start(stage, "fake_files");
    send(&r.tx, 1, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    let run = PathBuf::from(v["run"].as_str().unwrap());
    let file = run.join("files").join("x");
    let out = run.join("out");
    assert_eq!(
        v["text"].as_str().unwrap(),
        format!(
            "self={}.\nlit=$HOME\nout={}\n",
            file.display(),
            out.display()
        ),
        "{v}"
    );
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// A quote in the run directory refuses a program with files, as a newline does: the path
/// goes into a file's body, and a JSON body holding a quote in it would be invalid.
#[tokio::test]
async fn a_quote_in_the_run_directory_refuses_a_program_file() {
    let reg = Arc::new(registry(&[files_row(
        "fake_files",
        "stdin",
        &["--file", "$file.conf"],
        json!([{"name": "conf", "body": "{\"out\":\"$out_dir\"}\n"}]),
    )]));
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("bad\"name");
    let stage = ExternalDecodeStage::new(reg).with_run_dir(&run_dir);
    let r = start(stage, "fake_files");
    match result_within(r.handle, 5).await {
        Err(StageError::Failed(m)) => {
            assert!(m.contains("cannot take"), "{m}");
            assert!(m.contains(r#"\""#), "{m}");
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(
        !run_dir.exists(),
        "nothing made under the refused directory"
    );
}

/// Cleanup never changes a directory that a link points to. A link under `out/` to a
/// read-only directory outside the run is removed with the run; the directory keeps its
/// mode and its place.
#[cfg(unix)]
#[tokio::test]
async fn cleanup_does_not_chmod_through_a_link() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o500)).unwrap();
    let link = format!("$out_dir/escape={}", outside.display());
    let reg = Arc::new(registry(&[files_row(
        "fake_files",
        "stdin",
        &["--file", "$file.conf", "--out", "$out_dir", "--link", &link],
        json!([{"name": "conf", "body": "x=1\n"}]),
    )]));
    let run_dir = dir.path().join("run");
    let stage = ExternalDecodeStage::new(reg).with_run_dir(&run_dir);
    let mut r = start(stage, "fake_files");
    send(&r.tx, 1, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    let run = PathBuf::from(v["run"].as_str().unwrap());
    let escape = run.join("out").join("escape");
    assert!(
        std::fs::symlink_metadata(&escape)
            .unwrap()
            .file_type()
            .is_symlink(),
        "the program made no link"
    );
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    assert_eq!(
        std::fs::metadata(&outside).unwrap().permissions().mode() & 0o777,
        0o500,
        "the directory a link points to was changed"
    );
    assert!(outside.is_dir(), "the directory a link points to is gone");
    assert!(!run.exists(), "{} left behind", run.display());
}

/// A populated directory that a program left at mode 0000 under `out/` is removed with the
/// run: cleanup makes each real directory owner-writable before it descends.
#[cfg(unix)]
#[tokio::test]
async fn a_populated_directory_at_mode_0000_is_removed() {
    use std::os::unix::fs::PermissionsExt;
    let reg = Arc::new(registry(&[files_row(
        "fake_files",
        "stdin",
        &[
            "--file",
            "$file.conf",
            "--out",
            "$out_dir",
            "--locked",
            "$out_dir/locked",
        ],
        json!([{"name": "conf", "body": "x=1\n"}]),
    )]));
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("run");
    let stage = ExternalDecodeStage::new(reg).with_run_dir(&run_dir);
    let mut r = start(stage, "fake_files");
    send(&r.tx, 1, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    let run = PathBuf::from(v["run"].as_str().unwrap());
    let locked = run.join("out").join("locked");
    assert_eq!(
        std::fs::metadata(&locked).unwrap().permissions().mode() & 0o777,
        0,
        "the program did not leave {} at mode 0000",
        locked.display()
    );
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    assert!(!run.exists(), "{} left behind", run.display());
    assert_eq!(
        std::fs::read_dir(&run_dir).unwrap().count(),
        0,
        "run directory left behind"
    );
}

/// A run directory holding a control character (a newline) refuses a program with files
/// before anything is made, naming the path: a file body could not carry it.
#[tokio::test]
async fn a_control_character_in_the_run_directory_refuses_a_program_file() {
    let reg = Arc::new(registry(&[files_row(
        "fake_files",
        "stdin",
        &["--file", "$file.conf"],
        json!([{"name": "conf", "body": "x=1\n"}]),
    )]));
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("bad\nname");
    let stage = ExternalDecodeStage::new(reg).with_run_dir(&run_dir);
    let r = start(stage, "fake_files");
    match result_within(r.handle, 5).await {
        Err(StageError::Failed(m)) => {
            assert!(m.contains("cannot take"), "{m}");
            assert!(m.contains("bad\\nname"), "{m}");
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(
        !run_dir.exists(),
        "nothing made under the refused directory"
    );
}

/// A program that leaves a read-only directory under `out/` does not keep its run
/// directory: the run succeeds and the directory is gone.
#[tokio::test]
async fn a_read_only_directory_left_under_out_is_still_removed() {
    let reg = Arc::new(registry(&[files_row(
        "fake_files",
        "stdin",
        &[
            "--file",
            "$file.conf",
            "--out",
            "$out_dir",
            "--cache",
            "$out_dir/cache",
        ],
        json!([{"name": "conf", "body": "x=1\n"}]),
    )]));
    let dir = tempfile::tempdir().unwrap();
    let run_dir = dir.path().join("run");
    let stage = ExternalDecodeStage::new(reg).with_run_dir(&run_dir);
    let mut r = start(stage, "fake_files");
    send(&r.tx, 1, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    let run = PathBuf::from(v["run"].as_str().unwrap());
    let cache = run.join("out").join("cache");
    assert!(
        cache.metadata().unwrap().permissions().readonly(),
        "the program left {} writable",
        cache.display()
    );
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    assert!(!run.exists(), "{} left behind", run.display());
    assert_eq!(
        std::fs::read_dir(&run_dir).unwrap().count(),
        0,
        "run directory left behind"
    );
}

#[cfg(unix)]
mod run_dir {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn prepare_makes_missing_directories_private_and_leaves_an_existing_mode() {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("a").join("run");
        zeta_ext::prepare_run_dir(&run).unwrap();
        assert_eq!(mode(&run), 0o700);
        assert_eq!(mode(run.parent().unwrap()), 0o700);

        // A shared directory such as the system temp directory keeps its mode.
        let shared = dir.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o1777)).unwrap();
        zeta_ext::prepare_run_dir(&shared).unwrap();
        assert_eq!(mode(&shared), 0o1777);
        assert_eq!(
            std::fs::read_dir(&shared).unwrap().count(),
            0,
            "the writability probe left something behind"
        );
    }

    #[test]
    fn prepare_refuses_a_file_naming_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        std::fs::write(&file, "x").unwrap();
        let e = zeta_ext::prepare_run_dir(&file).unwrap_err();
        assert!(e.contains(file.to_str().unwrap()), "{e}");
        let below = file.join("run");
        let e = zeta_ext::prepare_run_dir(&below).unwrap_err();
        assert!(e.contains(below.to_str().unwrap()), "{e}");
    }

    #[test]
    fn prepare_refuses_an_unwritable_directory_naming_it() {
        if unsafe { geteuid() } == 0 {
            eprintln!(
                "prepare_refuses_an_unwritable_directory_naming_it: skipped: running as root, \
                 which writes anywhere"
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let ro = dir.path().join("ro");
        std::fs::create_dir(&ro).unwrap();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o500)).unwrap();
        let e = zeta_ext::prepare_run_dir(&ro).unwrap_err();
        assert!(e.contains(ro.to_str().unwrap()), "{e}");
    }

    unsafe extern "C" {
        fn geteuid() -> u32;
    }

    #[test]
    fn each_run_gets_a_new_private_subdirectory_and_never_reuses_a_name() {
        let dir = tempfile::tempdir().unwrap();
        // A leftover of someone else's, with a file of its own in it.
        let taken = dir.path().join("external-taken");
        std::fs::create_dir(&taken).unwrap();
        std::fs::write(taken.join("input"), "theirs").unwrap();
        let a = zeta_ext::external::run_subdir(dir.path()).unwrap();
        let b = zeta_ext::external::run_subdir(dir.path()).unwrap();
        assert_ne!(a.path(), b.path());
        assert_ne!(a.path(), taken);
        assert_eq!(mode(a.path()), 0o700);
        assert_eq!(std::fs::read(taken.join("input")).unwrap(), b"theirs");
    }
}

#[tokio::test]
async fn transport_publishes_services_and_aligned_frames() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../modes/fixtures/tv-test.ts"
    );
    let mut row = json_row(
        "fake_tv",
        "cs16",
        "stdin",
        &["--ts-port", "$ts_port", "--ts-file", fixture],
    );
    row["decoder"]["transport"] = json!({"via":"tcp","port":"$ts_port","container":"mpegts"});
    let stage = ExternalDecodeStage::new(Arc::new(registry(&[row])));
    let mut r = start_with(stage, "fake_tv", true);
    let mut rx = r.bus.subscribe(r.packets.as_ref().unwrap()).unwrap();
    send(&r.tx, 4, 480, 48000);
    let mut received = Vec::new();
    let fixture_bytes = std::fs::read(fixture).unwrap();
    while received.len() < fixture_bytes.len() {
        let frame = next_packet(&mut rx, 5).await.unwrap();
        let Payload::Ts { data, .. } = frame.payload else {
            panic!("expected TS");
        };
        assert_eq!(data.len() % 188, 0);
        assert!(data.len() <= 65536);
        received.extend_from_slice(&data);
    }
    assert_eq!(received, fixture_bytes);
    // The list waits for the decoder probe, which runs beside the reads.
    let services = ts_services(&r, Duration::from_secs(15))
        .await
        .expect("the service list in the context");
    assert_eq!(services.as_array().unwrap().len(), 4);
    assert_eq!(services[3]["scrambled"], true);
    loop {
        let event = next_event(&mut r.rx_out, 5).await.unwrap();
        if event["type"] == "quality" {
            assert_eq!(event["flagged_s"], 0);
            assert_eq!(event["continuity_s"], 0);
            break;
        }
    }
    drop(r.tx);
    result_within(r.handle, 5).await.unwrap();
}

/// Poll the context until `ts.services` is listed, for at most `within`.
async fn ts_services(r: &Running, within: Duration) -> Option<Value> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        let services = r.context.lock().unwrap()["ts"]["services"].clone();
        if services.is_array() {
            return Some(services);
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A handler that drops its transport connection and takes the next: the stage connects
/// again and goes on delivering the stream, the first batch of the new connection
/// flagged as a gap, and notes the loss.
#[tokio::test]
async fn transport_connects_again_when_the_handler_drops_it() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../modes/fixtures/tv-test.ts"
    );
    let mut row = json_row(
        "fake_tv",
        "cs16",
        "stdin",
        &[
            "--ts-port",
            "$ts_port",
            "--ts-file",
            fixture,
            "--ts-serves",
            "2",
        ],
    );
    row["decoder"]["transport"] = json!({"via":"tcp","port":"$ts_port","container":"mpegts"});
    let stage = ExternalDecodeStage::new(Arc::new(registry(&[row])));
    let r = start_with(stage, "fake_tv", true);
    let mut rx = r.bus.subscribe(r.packets.as_ref().unwrap()).unwrap();
    send(&r.tx, 4, 480, 48000);
    let fixture_bytes = std::fs::read(fixture).unwrap();
    for serve in 0..2 {
        let mut received = Vec::new();
        let mut first = true;
        while received.len() < fixture_bytes.len() {
            let frame = next_packet(&mut rx, 10)
                .await
                .unwrap_or_else(|| panic!("serve {serve}: ts frames stopped"));
            let Payload::Ts { data, gap, .. } = frame.payload else {
                panic!("expected TS");
            };
            assert_eq!(data.len() % 188, 0);
            if first && serve == 1 {
                assert!(gap, "the new connection's first batch is a gap");
            } else if !first {
                assert!(!gap, "serve {serve}: a gap within one connection");
            }
            first = false;
            received.extend_from_slice(&data);
        }
        assert_eq!(received, fixture_bytes, "serve {serve}");
    }
    assert_eq!(
        r.context.lock().unwrap()["external"]["transport"],
        "handler closed its transport output"
    );
    drop(r.tx);
    result_within(r.handle, 5).await.unwrap();
}

/// A KISS frame on the wire, as a TNC sends it: FENDs around its data command and its bytes
/// escaped.
fn kiss_wire(frame: &[u8]) -> Vec<u8> {
    let mut k = vec![0xC0, 0x00];
    for &b in frame {
        match b {
            0xC0 => k.extend([0xDB, 0xDC]),
            0xDB => k.extend([0xDB, 0xDD]),
            b => k.push(b),
        }
    }
    k.push(0xC0);
    k
}

/// `wire` as the comma-separated hex `fake_kiss` reads from `FAKE_KISS_FRAMES`.
fn kiss_env(wire: &[Vec<u8>]) -> String {
    wire.iter()
        .map(|w| w.iter().map(|b| format!("{b:02x}")).collect::<String>())
        .collect::<Vec<_>>()
        .join(",")
}

/// A `kiss_frames` row on `fake_kiss`, its program given `extra` arguments.
fn kiss_row(id: &str, extra: &[&str]) -> Value {
    let mut args = vec!["--port", "$port"];
    args.extend_from_slice(extra);
    row(
        id,
        &fake("fake_kiss"),
        &args,
        "cs16",
        2_400_000,
        "stdin",
        "tcp",
        "kiss_frames",
        "{src} > {dst}: {info}",
        json!({"src": {"type": "string"}, "dst": {"type": "string"}, "info": {"type": "string"}}),
    )
}

/// The shipped APRS row, with its decoder replaced by `fake_kiss` over a KISS socket: its
/// protocol, event summary and subject stay as shipped.
fn aprs_row_on_fake_kiss() -> Value {
    let mut r: Value = serde_json::from_str(include_str!("../../../modes/aprs_decode.json"))
        .expect("the shipped aprs_decode row");
    r["decoder"] = kiss_row("aprs_decode", &[])["decoder"].clone();
    r
}

#[tokio::test]
async fn kiss_frames_rows_publish_one_event_per_frame() {
    use zeta_dsp::fixtures::ax25_ui_frame;
    let a = ax25_ui_frame("VK3ABC", "APZETA", &[], b"!3745.00S/14458.00E>one");
    let b = ax25_ui_frame(
        "VK3DEF",
        "APZETA",
        &["WIDE1-1"],
        b"!3745.00S/14458.00E>a\xC0b",
    );
    // As a TNC sends them: without their FCS.
    let wire = [kiss_wire(&a[..a.len() - 2]), kiss_wire(&b[..b.len() - 2])];
    let aprs = aprs_row_on_fake_kiss();
    assert_eq!(
        aprs["subject"]["key"], "src",
        "the subject the APRS page keys on"
    );
    let stage = ExternalDecodeStage::new(Arc::new(registry(&[aprs])))
        .with_env([("FAKE_KISS_FRAMES", kiss_env(&wire))]);
    let mut r = start(stage, "aprs_decode");
    send(&r.tx, 4, 4_800, 2_400_000);
    let first = next_event(&mut r.rx_out, 10)
        .await
        .expect("the first frame's event");
    assert_eq!(first["protocol"], "aprs");
    assert_eq!(first["src"], "VK3ABC");
    assert_eq!(first["summary"], "VK3ABC > APZETA: !3745.00S/14458.00E>one");
    let second = next_event(&mut r.rx_out, 10)
        .await
        .expect("the second frame's event");
    assert_eq!(second["src"], "VK3DEF");
    assert_eq!(second["dst"], "APZETA");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

#[tokio::test]
async fn a_kiss_program_that_exits_at_once_still_delivers_its_frame() {
    use zeta_dsp::fixtures::ax25_ui_frame;
    let a = ax25_ui_frame("VK3ABC", "APZETA", &[], b"!3745.00S/14458.00E>once");
    let wire = [kiss_wire(&a[..a.len() - 2])];
    let stage = ExternalDecodeStage::new(Arc::new(registry(&[kiss_row(
        "fake_kiss",
        &["--exit-at-once"],
    )])))
    .with_env([("FAKE_KISS_FRAMES", kiss_env(&wire))]);
    let mut r = start(stage, "fake_kiss");
    // The program exits 0 while its input is open: the run fails after the frame is out.
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("the frame written before the exit is still an event");
    assert_eq!(v["src"], "VK3ABC");
    drop(r.tx);
    let _ = result_within(r.handle, 10).await;
}

#[tokio::test]
async fn an_oversize_kiss_frame_is_dropped_and_noted_and_the_next_frame_reads() {
    use zeta_dsp::fixtures::ax25_ui_frame;
    let a = ax25_ui_frame("VK3ABC", "APZETA", &[], b"!3745.00S/14458.00E>after");
    // Command 0 then 5000 bytes that are no frame: over the 4096-byte bound, so dropped.
    let mut flood = vec![0xC0, 0x00];
    flood.extend(std::iter::repeat_n(0x55u8, 5000));
    flood.push(0xC0);
    let wire = [flood, kiss_wire(&a[..a.len() - 2])];
    let stage = ExternalDecodeStage::new(Arc::new(registry(&[kiss_row("fake_kiss", &[])])))
        .with_env([("FAKE_KISS_FRAMES", kiss_env(&wire))]);
    let mut r = start(stage, "fake_kiss");
    send(&r.tx, 4, 4_800, 2_400_000);
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("the frame after the flood");
    assert_eq!(v["src"], "VK3ABC");
    let context = r.context.clone();
    until("the oversize frame is noted", || {
        context.lock().unwrap()["external"]["kiss"]["oversize"] == 1
    })
    .await;
    drop(r.tx);
    let _ = result_within(r.handle, 10).await;
}

/// A block with `port_max` gets its port from the range up to `port_max`, below the
/// ephemeral range, and the program can bind it. A block without the field, the same
/// program, is given a port above the ephemeral range as before.
#[tokio::test]
async fn a_port_max_block_is_given_a_port_within_its_range() {
    let mut bounded = files_row(
        "fake_files",
        "stdin",
        &["--file", "$file.conf"],
        json!([{"name": "conf", "body": "port=$port\n"}]),
    );
    bounded["decoder"]["port_max"] = json!(49151);
    let reg = Arc::new(registry(&[bounded]));
    let dir = tempfile::tempdir().unwrap();
    let stage = ExternalDecodeStage::new(reg).with_run_dir(dir.path().join("run"));
    let mut r = start(stage, "fake_files");
    send(&r.tx, 1, 480, 48_000);
    let v = next_event(&mut r.rx_out, 10).await.expect("an event");
    let port = v["port"].as_u64().unwrap_or(0);
    assert!((1024..=49151).contains(&port), "outside 1024..=49151: {v}");
    assert_eq!(v["port_free"], true, "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
}

/// An oversize frame closed by its FEND, then an idle socket (no further frame, the input
/// still open): its drop is noted while the run waits, not at the next frame.
#[tokio::test]
async fn an_oversize_kiss_frame_is_noted_while_the_socket_idles() {
    let mut flood = vec![0xC0, 0x00];
    flood.extend(std::iter::repeat_n(0x55u8, 5000));
    flood.push(0xC0);
    let stage = ExternalDecodeStage::new(Arc::new(registry(&[kiss_row("fake_kiss", &[])])))
        .with_env([("FAKE_KISS_FRAMES", kiss_env(&[flood]))]);
    let r = start(stage, "fake_kiss");
    let context = r.context.clone();
    until("the oversize frame is noted", || {
        context.lock().unwrap()["external"]["kiss"]["oversize"] == 1
    })
    .await;
    drop(r.tx);
    let _ = result_within(r.handle, 10).await;
}

/// The program exits while a child it forked still holds the socket; the child sends an
/// oversize frame and closes within the drain window. The drop is noted as it is read.
#[tokio::test]
async fn an_oversize_kiss_frame_sent_while_the_child_exit_drains_is_noted() {
    let mut flood = vec![0xC0, 0x00];
    flood.extend(std::iter::repeat_n(0x55u8, 5000));
    flood.push(0xC0);
    let stage = ExternalDecodeStage::new(Arc::new(registry(&[kiss_row(
        "fake_kiss",
        &["--hand-off"],
    )])))
    .with_env([("FAKE_KISS_FRAMES", kiss_env(&[flood]))]);
    let r = start(stage, "fake_kiss");
    let context = r.context.clone();
    until("the oversize frame read during the drain is noted", || {
        context.lock().unwrap()["external"]["kiss"]["oversize"] == 1
    })
    .await;
    drop(r.tx);
    let _ = result_within(r.handle, 10).await;
}

/// An oversize frame cut short by the program closing its socket: the drop at the end of
/// the input is counted and noted.
#[tokio::test]
async fn an_oversize_kiss_frame_cut_by_the_end_of_the_output_is_noted() {
    let mut flood = vec![0xC0, 0x00];
    flood.extend(std::iter::repeat_n(0x55u8, 5000));
    let stage = ExternalDecodeStage::new(Arc::new(registry(&[kiss_row(
        "fake_kiss",
        &["--exit-at-once"],
    )])))
    .with_env([("FAKE_KISS_FRAMES", kiss_env(&[flood]))]);
    let r = start(stage, "fake_kiss");
    let context = r.context.clone();
    until("the cut oversize frame is noted", || {
        context.lock().unwrap()["external"]["kiss"]["oversize"] == 1
    })
    .await;
    drop(r.tx);
    let _ = result_within(r.handle, 10).await;
}

// The AM and SSB program rows: the demodulator the row's `decoder.demod` names runs
// between the channel and the program, as a job of the row runs it (the plan's Task
// 8a), and the fake program measures the audio it passes (`--measure`, above).

/// The least legal band of an SSB row: 2 × 2800 Hz of audio, both sidebands held.
const SSB_BAND_HZ: u64 = 5_600;

/// A program row reading raw s16 audio at 48 kHz through `demod`, the program measuring
/// the tone levels at `freqs` Hz (comma-separated): the AM and SSB rows' base.
fn demod_row(id: &str, demod: Value, freqs: &str) -> Value {
    let mut r = row(
        id,
        &fake("fake_lines"),
        &["--rate", "48000", "--measure", freqs],
        "s16",
        48_000,
        "stdin",
        "stdout",
        "json_lines",
        "{n} samples, levels {levels_db}",
        json!({"levels_db": {"type": "object"}, "n": {"type": "integer"}}),
    );
    r["decoder"]["input"] = json!({
        "stream": "audio", "format": "s16", "rate_hz": 48_000, "via": "stdin", "container": "raw"
    });
    r["decoder"]["demod"] = demod;
    r
}

/// An SSB program row demodulating `sideband` at 48 kHz, 2800 Hz of audio, at its
/// least legal band: the row the sideband tests run.
fn ssb_row(id: &str, sideband: &str, freqs: &str) -> Value {
    let mut r = demod_row(
        id,
        json!({
            "kind": "ssb", "sideband": sideband,
            "audio_rate_hz": 48_000, "audio_bandwidth_hz": 2_800
        }),
        freqs,
    );
    r["band"]["bandwidth_hz"] = json!(SSB_BAND_HZ);
    r
}

/// Run the graph `template::expand` builds for a job of mode `id` at `tuning` over `iq`
/// at `rate_hz`, and return the event the row's program published. Each node's stage is
/// the real one its kind names (a `launch` pared to these rows' graphs: one stream per
/// edge, its node's stage spawned, the stream unregistered once the node has ended, so
/// each next stage sees its input close in turn).
async fn run_row_graph(
    reg: &ModeRegistry,
    id: &str,
    tuning: Tuning,
    iq: &[Complex<f32>],
    rate_hz: u64,
) -> Result<Value, String> {
    let m = reg
        .get(id)
        .ok_or_else(|| format!("mode {id} is not listed"))?;
    let g = template::expand(
        &m.row,
        &m.handlers[0],
        None,
        tuning,
        rate_hz,
        AudioPolicy::default(),
        None,
        None,
    )
    .map_err(|e| e.to_string())?;
    let bus = Arc::new(StreamBus::new(1024));
    let edges: Vec<StreamId> = g
        .edges
        .iter()
        .map(|e| bus.register(e.kind, prov()))
        .collect();
    // Each node's stage, the real one its kind names, its inputs one per incoming edge
    // (else the root's input), its outputs the edges leaving it, its extras fresh
    // streams (a demodulator's squelch events; the program's events, read here).
    // The root feed's ring holds every chunk of the run: a sender driven as fast as the
    // stages pull drops older frames from a small ring, cutting a high-rate feed's run
    // short (its seconds need more chunks than a 48 kHz feed's).
    let (tx, _) = broadcast::channel(iq.len().div_ceil(4_800).max(64));
    let mut tasks = Vec::new();
    let mut events = None;
    for n in &g.nodes {
        let stage: Arc<dyn Stage> = match n.kind.as_str() {
            "channel" => Arc::new(zeta_dsp::channel::ChannelStage::new()),
            "am_demod" => Arc::new(zeta_dsp::am::AmDemodStage::new()),
            "ssb_demod" => Arc::new(zeta_dsp::am::SsbDemodStage::new()),
            "external_decode" => Arc::new(ExternalDecodeStage::new(Arc::new(reg.clone()))),
            kind => panic!("no stage for {kind}"),
        };
        let mut inputs = Vec::new();
        if g.edges.iter().any(|e| e.to == n.id) {
            for (e, sid) in g.edges.iter().zip(&edges) {
                if e.to == n.id {
                    inputs.push(bus.subscribe(sid).expect("registered"));
                }
            }
        } else {
            inputs.push(tx.subscribe());
        }
        let kinds = stage.outputs_for(&n.params);
        let mut leaving: Vec<(StreamKind, StreamId)> = g
            .edges
            .iter()
            .zip(&edges)
            .filter(|(e, _)| e.from == n.id)
            .map(|(e, sid)| (e.kind, sid.clone()))
            .collect();
        let mut outputs = Vec::new();
        for k in &kinds {
            match leaving.iter().position(|(ek, _)| ek == k) {
                Some(i) => outputs.push(leaving.remove(i).1),
                None => outputs.push(bus.register(*k, prov())),
            }
        }
        if n.kind.as_str() == template::EXTERNAL_DECODE_KIND {
            let sid = outputs.first().expect("the program's event output");
            events = Some(bus.subscribe(sid).expect("registered"));
        }
        let (params, cancel, ctx) = (
            n.params.clone(),
            CancellationToken::new(),
            StageContext::new(SourceId("s".into())),
        );
        let (b, ins, outs) = (bus.clone(), inputs, outputs);
        let handle =
            tokio::spawn(async move { stage.run(params, ins, outs, b, cancel, ctx).await });
        tasks.push((n.id.clone(), n.kind.clone(), handle));
    }
    for (at, chunk) in iq.chunks(4_800).enumerate() {
        let t0 = Timestamp(at as u64 * 4_800 * 1_000_000_000 / rate_hz);
        let frame = Frame::new(
            StreamId::new(),
            prov(),
            Payload::Iq(IqBlock {
                t0,
                sample_rate_hz: Hz(rate_hz),
                center_hz: Hz(tuning.center_hz.0),
                samples: chunk.to_vec().into(),
            }),
        );
        tx.send(frame)
            .map_err(|_| "the channel stage is not running")?;
    }
    drop(tx);
    let mut events = events.ok_or("the graph gave the program no event stream")?;
    for (id, kind, handle) in tasks {
        let run = tokio::time::timeout(Duration::from_secs(60), handle)
            .await
            .map_err(|_| format!("the {kind} stage of {id:?} did not end"))?
            .map_err(|e| format!("the {kind} stage of {id:?} stopped: {e}"))?;
        run.map_err(|e| format!("the {kind} stage of {id:?} failed: {e}"))?;
        for (e, sid) in g.edges.iter().zip(&edges) {
            if e.from == id {
                bus.unregister(sid);
            }
        }
    }
    next_event(&mut events, 60)
        .await
        .ok_or_else(|| "the program published no event".into())
}

/// The event's measured level of the tone at `f` Hz, dB below s16 full scale.
fn level(ev: &Value, f: &str) -> f64 {
    ev["levels_db"][f]
        .as_f64()
        .unwrap_or_else(|| panic!("{f} Hz in {ev}"))
}

/// The checks every measured tone meets (review 2, items 1 and 2): at least a second of
/// samples after the half second the AGC needs to settle is skipped (an input that
/// carried no tone gives none), and each measured tone at least 20 dB above the floor
/// at `floor_hz`, a frequency no tone was sent at. Silence fails both — `measure`
/// gives it the same level at every frequency — so what follows is proved by tones,
/// not by an empty passband measuring alike at every frequency.
fn assert_tones_stand(ev: &Value, tones: &[&str], floor_hz: &str) {
    let n = ev["n"]
        .as_u64()
        .unwrap_or_else(|| panic!("the sample count n in {ev}"));
    assert!(
        n >= 48_000,
        "{n} samples measured after the AGC's settling: less than a second at 48 kHz"
    );
    let floor = level(ev, floor_hz);
    for t in tones {
        let at = level(ev, t);
        assert!(
            at - floor >= 20.0,
            "{t} Hz at {at} dB, the floor {floor_hz} Hz at {floor} dB: not 20 dB above"
        );
    }
}

/// A synthesised AM carrier with a 2400 Hz tone reaches the program's audio-measuring
/// mode at 2400 Hz within 3 dB of the 1000 Hz tone's level: the demodulator's audio
/// passband holds what a program needs (ACARS's tones at 48 kHz). Both tones stand
/// 20 dB above the 1700 Hz floor (no tone is sent there) over at least a second of
/// measured samples, so the passband is proved by the two tones, not by silence.
#[tokio::test]
async fn an_am_program_row_passes_a_2400_hz_tone_within_3_db_of_a_1000_hz_tone() {
    let reg = registry(&[demod_row(
        "fake_am",
        json!({"kind": "am", "audio_rate_hz": 48_000}),
        "1000,1700,2400",
    )]);
    let audio: Vec<f32> = synth::tone(48_000, 96_000, 1000.0, 0.25)
        .iter()
        .zip(synth::tone(48_000, 96_000, 2400.0, 0.25))
        .map(|(a, b)| a + b)
        .collect();
    let iq = synth::am_modulate(&audio, 48_000, 48_000, 1.0, 0.0);
    let tuning = Tuning {
        center_hz: Hz(131_250_000),
        bandwidth_hz: Hz(12_500),
    };
    let ev = run_row_graph(&reg, "fake_am", tuning, &iq, 48_000)
        .await
        .expect("the row's graph runs");
    assert_tones_stand(&ev, &["1000", "2400"], "1700");
    let (at_1000, at_2400) = (level(&ev, "1000"), level(&ev, "2400"));
    assert!(
        (at_1000 - at_2400).abs() <= 3.0,
        "2400 Hz at {at_2400} dB, 1000 Hz at {at_1000} dB: not within 3 dB"
    );
}

/// The SSB tests' feed rate, Hz: a radio-like 384 kHz. The channel filter's taps have a
/// fixed length (63 for these feeds, whose channels do not decimate), never sized from
/// the cutoff, so its skirt spans a fixed share of the source rate and the sideband's
/// top (2600 Hz against 700 Hz on the row's 5600 Hz band) rides into it by however deep
/// the source rate puts it there: worst between about 48 and 200 kHz (about 4 dB at
/// 48 kHz), nearly flat at 12 kHz and at 384 kHz and above. The passband runs feed this
/// rate so that they test the demodulator; the 48 kHz run below pins the known droop.
const SSB_RATE_HZ: u32 = 384_000;

/// The SSB tests' feed length, seconds: like the AM test's two seconds, leaving a
/// second and a half of measured samples after the half second the AGC needs to settle.
const SSB_SECS: usize = 2;

/// The SSB tests' feed: the audio tones `freqs`, equal in level, as one signal on the
/// upper (`usb`) or lower sideband of a suppressed carrier.
fn ssb_feed(usb: bool, freqs: &[f64]) -> Vec<Complex<f32>> {
    ssb_feed_at(SSB_RATE_HZ, usb, freqs)
}

/// The SSB tests' feed at `rate_hz`: the audio tones `freqs`, equal in level, as one
/// signal on the upper (`usb`) or lower sideband of a suppressed carrier.
fn ssb_feed_at(rate_hz: u32, usb: bool, freqs: &[f64]) -> Vec<Complex<f32>> {
    let len = rate_hz as usize * SSB_SECS;
    freqs
        .iter()
        .map(|&f| {
            synth::ssb_modulate(
                &synth::tone(rate_hz, len, f, 0.5),
                rate_hz,
                rate_hz,
                usb,
                0.0,
            )
        })
        .reduce(|a, b| a.iter().zip(&b).map(|(x, y)| x + y).collect())
        .expect("a tone")
}

/// Silence fails the checks the AM test makes (review 2, item 1): `measure` floors
/// every tone's power at 1.0 and its sample count at 1, so zeroed input measures the
/// same level at every frequency and empty input measures no samples. The fake is fed
/// zeros directly and its output must fail the test's checks — no tone 20 dB above the
/// floor — so the AM test above cannot pass on a silent channel.
#[test]
fn silence_fails_the_am_tests_tone_checks() {
    let measure = |pcm: &[u8]| {
        use std::io::Write as _;
        let mut child = std::process::Command::new(fake("fake_lines"))
            .args(["--rate", "48000", "--measure", "1000,1700,2400"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("the fake runs");
        child
            .stdin
            .take()
            .expect("stdin piped")
            .write_all(pcm)
            .expect("the fake reads its input");
        let out = child.wait_with_output().expect("the fake ends");
        assert!(out.status.success(), "{:?}", out.status);
        serde_json::from_slice::<Value>(&out.stdout).expect("one JSON line")
    };
    // Two seconds of zeroed s16 samples: 72000 of them are measured after the skip.
    let zeros = measure(&vec![0u8; 4 * 48_000]);
    assert_eq!(zeros["n"], 72_000, "{zeros}");
    let at_1000 = level(&zeros, "1000");
    assert!(
        at_1000 - level(&zeros, "1700") < 20.0,
        "every tone measures the same level on zeros ({zeros}): silence must fail the \
         AM test's 20 dB floor check"
    );
    // Fed nothing at all, there is not a second of samples to measure.
    let empty = measure(&[]);
    assert!(
        empty["n"].as_u64().unwrap_or(0) < 48_000,
        "{empty}: an empty input must fail the sample-count check"
    );
}

/// The wanted sideband and the other one (the plan's Task 8a, review 2's item 2): on a
/// USB row at its least legal band, a wanted tone at the carrier + 1500 Hz and an
/// equally loud tone on the other sideband at the carrier - 1000 Hz come out as the
/// wanted tone within 3 dB of a lone tone's level, the other tone at least 30 dB under
/// it. The lone-tone comparison catches the other sideband but not a channel filter
/// that cuts the top of the sideband (the top tone's lone run goes through the same
/// cut), so the passband is checked in one run: a lower wanted tone (the carrier +
/// 700 Hz) and the top tone (the carrier + 2600 Hz, the row's 2800 Hz of audio less
/// 200 Hz) together, sharing the AGC's gain, the top within 3 dB of the lower.
#[tokio::test]
async fn a_usb_program_row_holds_its_sideband_from_bottom_to_top() {
    let reg = registry(&[ssb_row("fake_ssb_usb", "usb", "700,1000,1500,1700,2600")]);
    let tuning = Tuning {
        center_hz: Hz(7_100_000),
        bandwidth_hz: Hz(SSB_BAND_HZ),
    };
    // The passband in one run: the lower wanted tone and the top tone together,
    // sharing the AGC's gain, the top within 3 dB of the lower.
    let ev = run_row_graph(
        &reg,
        "fake_ssb_usb",
        tuning,
        &ssb_feed(true, &[700.0, 2600.0]),
        SSB_RATE_HZ as u64,
    )
    .await
    .expect("the passband run's graph runs");
    assert_tones_stand(&ev, &["700", "2600"], "1700");
    let (at_700, at_2600) = (level(&ev, "700"), level(&ev, "2600"));
    assert!(
        (at_700 - at_2600).abs() <= 3.0,
        "700 Hz at {at_700} dB, 2600 Hz at {at_2600} dB: the top of the sideband is cut"
    );
    // The wanted tone on the upper sideband, an equally loud one on the lower.
    for wanted in [1500.0, 2600.0] {
        let solo = run_row_graph(
            &reg,
            "fake_ssb_usb",
            tuning,
            &ssb_feed(true, &[wanted]),
            SSB_RATE_HZ as u64,
        )
        .await
        .expect("the lone tone's graph runs");
        let solo_level = solo["levels_db"][format!("{wanted:.0}").as_str()]
            .as_f64()
            .unwrap_or_else(|| panic!("the lone {wanted:.0} Hz tone measured: {solo}"));
        let both: Vec<Complex<f32>> = ssb_feed(true, &[wanted])
            .iter()
            .zip(ssb_feed(false, &[1000.0]))
            .map(|(a, b)| a + b)
            .collect();
        let ev = run_row_graph(&reg, "fake_ssb_usb", tuning, &both, SSB_RATE_HZ as u64)
            .await
            .expect("the row's graph runs");
        let wanted_key = format!("{wanted:.0}");
        assert_tones_stand(&ev, &[wanted_key.as_str()], "1700");
        let at = |f: &str| {
            ev["levels_db"][f]
                .as_f64()
                .unwrap_or_else(|| panic!("{f} Hz in {ev}"))
        };
        let (wanted_level, other_level) = (at(&wanted_key), at("1000"));
        assert!(
            (wanted_level - solo_level).abs() <= 3.0,
            "{wanted:.0} Hz at {wanted_level} dB, a lone tone's level {solo_level} dB: \
             not within 3 dB"
        );
        assert!(
            wanted_level - other_level >= 30.0,
            "{wanted:.0} Hz at {wanted_level} dB, the other sideband's 1000 Hz at \
             {other_level} dB: not 30 dB under"
        );
    }
}

/// A tripwire at the skirt's worst source rate (see `SSB_RATE_HZ`): the passband run of
/// the USB test above, fed at 48 kHz, where the channel filter's fixed 63 taps put the
/// sideband's top about 4 dB under its bottom. The top must stay within 6 dB of the
/// lower tone, with the same sample-count and floor checks, so a change to the channel
/// filter's taps shows up here: a fix that sizes them from the cutoff flattens the
/// droop, and a regression deepens it past the bound.
#[tokio::test]
async fn a_usb_program_row_at_48_khz_pins_the_channel_filters_sideband_droop() {
    let reg = registry(&[ssb_row("fake_ssb_usb", "usb", "700,1000,1500,1700,2600")]);
    let tuning = Tuning {
        center_hz: Hz(7_100_000),
        bandwidth_hz: Hz(SSB_BAND_HZ),
    };
    let ev = run_row_graph(
        &reg,
        "fake_ssb_usb",
        tuning,
        &ssb_feed_at(48_000, true, &[700.0, 2600.0]),
        48_000,
    )
    .await
    .expect("the passband run's graph runs");
    assert_tones_stand(&ev, &["700", "2600"], "1700");
    let (at_700, at_2600) = (level(&ev, "700"), level(&ev, "2600"));
    assert!(
        (at_700 - at_2600).abs() <= 6.0,
        "700 Hz at {at_700} dB, 2600 Hz at {at_2600} dB: the channel filter's droop moved"
    );
}

/// LSB mirrors USB (the plan's Task 8a, review 2's item 2): the same two tones
/// demodulate on the lower sideband, the wanted one within 3 dB of a lone tone's level
/// and the other at least 30 dB under it, at the bottom and the top of the sideband,
/// with the passband (a lower wanted tone at the carrier - 700 Hz and the top tone at
/// the carrier - 2600 Hz) checked in one run.
#[tokio::test]
async fn an_lsb_program_row_mirrors_the_wanted_sideband() {
    let reg = registry(&[ssb_row("fake_ssb_lsb", "lsb", "700,1000,1500,1700,2600")]);
    let tuning = Tuning {
        center_hz: Hz(7_100_000),
        bandwidth_hz: Hz(SSB_BAND_HZ),
    };
    // The passband in one run: the lower wanted tone and the top tone together,
    // sharing the AGC's gain, the top within 3 dB of the lower (as USB's run above).
    let ev = run_row_graph(
        &reg,
        "fake_ssb_lsb",
        tuning,
        &ssb_feed(false, &[700.0, 2600.0]),
        SSB_RATE_HZ as u64,
    )
    .await
    .expect("the passband run's graph runs");
    assert_tones_stand(&ev, &["700", "2600"], "1700");
    let (at_700, at_2600) = (level(&ev, "700"), level(&ev, "2600"));
    assert!(
        (at_700 - at_2600).abs() <= 3.0,
        "700 Hz at {at_700} dB, 2600 Hz at {at_2600} dB: the top of the sideband is cut"
    );
    for wanted in [1500.0, 2600.0] {
        let solo = run_row_graph(
            &reg,
            "fake_ssb_lsb",
            tuning,
            &ssb_feed(false, &[wanted]),
            SSB_RATE_HZ as u64,
        )
        .await
        .expect("the lone tone's graph runs");
        let solo_level = solo["levels_db"][format!("{wanted:.0}").as_str()]
            .as_f64()
            .unwrap_or_else(|| panic!("the lone {wanted:.0} Hz tone measured: {solo}"));
        let both: Vec<Complex<f32>> = ssb_feed(false, &[wanted])
            .iter()
            .zip(ssb_feed(true, &[1000.0]))
            .map(|(a, b)| a + b)
            .collect();
        let ev = run_row_graph(&reg, "fake_ssb_lsb", tuning, &both, SSB_RATE_HZ as u64)
            .await
            .expect("the row's graph runs");
        let wanted_key = format!("{wanted:.0}");
        assert_tones_stand(&ev, &[wanted_key.as_str()], "1700");
        let at = |f: &str| {
            ev["levels_db"][f]
                .as_f64()
                .unwrap_or_else(|| panic!("{f} Hz in {ev}"))
        };
        let (wanted_level, other_level) = (at(&wanted_key), at("1000"));
        assert!(
            (wanted_level - solo_level).abs() <= 3.0,
            "{wanted:.0} Hz at {wanted_level} dB, a lone tone's level {solo_level} dB: \
             not within 3 dB"
        );
        assert!(
            wanted_level - other_level >= 30.0,
            "{wanted:.0} Hz at {wanted_level} dB, the other sideband's 1000 Hz at \
             {other_level} dB: not 30 dB under"
        );
    }
}

/// external_decode's program rows may keep the files their programs write (their
/// `decoder.artefacts`), in the `ArtefactStore` the context carries. The tests below
/// run the fake `fake_artefacts` and read what ends up in the store (`artefacts_list`
/// reads the same records through an operation).
mod artefacts {
    use super::*;

    /// A program row `id` running `fake_artefacts` with `args`, its `decoder.artefacts`
    /// block `artefacts`.
    fn artefacts_row(id: &str, args: &[&str], artefacts: Value) -> Value {
        let mut r = row(
            id,
            &fake("fake_artefacts"),
            args,
            "cs16",
            48_000,
            "stdin",
            "stdout",
            "json_lines",
            "{file}",
            json!({
                "file": {"type": "string"},
                "text": {"type": "string"},
                "n": {"type": "integer"}
            }),
        );
        r["decoder"]["artefacts"] = artefacts;
        r
    }

    /// The store the sweep keeps artefacts in, beside the run's directory.
    fn arf_store(dir: &Path) -> Arc<ArtefactStore> {
        ArtefactStore::open(dir, BurstPolicy::default()).unwrap()
    }

    /// A run of an artefacts row: like [`start`], with the artefact store `store` in
    /// the context (what the sweep writes) and the job's own id, so records name the
    /// job.
    fn start_artefacts(
        stage: ExternalDecodeStage,
        mode: &str,
        store: Arc<ArtefactStore>,
    ) -> Running {
        let bus = Arc::new(StreamBus::new(64));
        let out = bus.register(StreamKind::Event, prov());
        let rx_out = bus.subscribe(&out).unwrap();
        let (tx, rx_in) = broadcast::channel(64);
        let context = Arc::new(Mutex::new(json!({})));
        let notes = Arc::new(Mutex::new(Vec::new()));
        let (c, n) = (context.clone(), notes.clone());
        let cancel = CancellationToken::new();
        let run_cancel = cancel.clone();
        let mode = mode.to_string();
        let ctx = StageContext::new(SourceId("s".into()))
            .with_note(Arc::new(move |v: Value| {
                let mut cx = c.lock().unwrap();
                for (k, x) in v.as_object().unwrap() {
                    cx[k] = x.clone();
                }
                n.lock().unwrap().push(v);
            }))
            .with_artefacts(store.clone());
        let b = bus.clone();
        let handle = tokio::spawn(async move {
            stage
                .run(
                    json!({ "mode": mode }),
                    vec![rx_in],
                    vec![out],
                    b,
                    run_cancel,
                    ctx,
                )
                .await
        });
        Running {
            tx,
            rx_out,
            context,
            notes,
            bus,
            packets: None,
            cancel,
            handle,
        }
    }

    /// [`send`] with the job's id in the frames' provenance: the job a node runs
    /// carries there, and the artefact records name.
    fn send_job(tx: &broadcast::Sender<Frame>, frames: usize, samples: usize, rate_hz: u64) {
        for _ in 0..frames {
            let mut f = iq_frame(&tone(samples), rate_hz);
            f.provenance.job = Some(JobId("job-1".into()));
            let _ = tx.send(f);
        }
    }

    /// A file written slowly is stored only once it has settled, and its event carries
    /// the artefact's id.
    #[tokio::test]
    async fn a_file_written_slowly_is_stored_once_it_has_settled() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "600", "slow"],
            json!({"patterns": ["*.png"], "settle_ms": 600}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        // Half a file, and one whole but young, are never moved.
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(
            store.list().is_empty(),
            "stored a file that had not settled"
        );
        until("the file is stored", || store.list().len() == 1).await;
        let rec = &store.list()[0];
        assert_eq!(rec.file, "picture.png");
        assert_eq!(rec.bytes, 128);
        assert_eq!(rec.media_type, "image/png");
        assert_eq!(rec.center_hz.0, 144_800_000);
        assert_eq!(rec.job, JobId("job-1".into()));
        assert_eq!(rec.mode.as_deref(), Some("fake_artefacts"));
        assert!(rec.handler.is_some());
        let ev = next_event(&mut r.rx_out, 10).await.expect("an event");
        assert_eq!(ev["artefact"], rec.id, "{ev}");
        assert_eq!(ev["file"], "picture.png");
        assert_eq!(ev["text"], "written");
        assert!(
            next_event(&mut r.rx_out, 1).await.is_none(),
            "one event for the line and its file"
        );
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    }

    /// A link, a name no pattern matches and an oversized file are never moved, and
    /// each kind is noted once.
    #[tokio::test]
    async fn a_link_an_unmatched_name_and_an_oversize_file_are_skipped_once_each() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "200", "mixed"],
            json!({"patterns": ["*.png"], "settle_ms": 200, "max_bytes": 100}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(
            store.list().is_empty(),
            "stored a link, an unmatched name or an oversized file"
        );
        let skipped = r.context.lock().unwrap()["external"]["artefacts"]["skipped"].clone();
        assert_eq!(
            skipped,
            json!({"symlink": 1, "name": 1, "bytes": 1}),
            "{skipped}"
        );
        let count = r
            .notes
            .lock()
            .unwrap()
            .iter()
            .filter(|n| n["external"]["artefacts"]["skipped"].is_object())
            .count();
        assert_eq!(count, 3, "each kind noted once");
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    }

    /// A line first, then the file it names: one event, with the artefact's id.
    #[tokio::test]
    async fn a_line_then_its_file_is_one_event_with_the_artefact_id() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "linefirst"],
            json!({"patterns": ["*.png"], "settle_ms": 400}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let ev = next_event(&mut r.rx_out, 10).await.expect("an event");
        assert_eq!(ev["file"], "picture.png");
        assert_eq!(ev["text"], "written");
        until("the file is stored", || store.list().len() == 1).await;
        let rec = &store.list()[0];
        assert_eq!(rec.file, "picture.png");
        assert_eq!(ev["artefact"], rec.id, "{ev}");
        assert!(
            next_event(&mut r.rx_out, 1).await.is_none(),
            "one event for the line and its file"
        );
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    }

    /// A line naming its file by the full path it wrote, inside the run's own output
    /// directory, is that path's label under the directory: held and joined to the
    /// file, as a relative label is.
    #[tokio::test]
    async fn a_line_naming_its_file_by_full_path_inside_the_output_is_joined() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "absolute"],
            json!({"patterns": ["*.png"], "settle_ms": 400}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let ev = next_event(&mut r.rx_out, 10).await.expect("an event");
        assert_eq!(ev["text"], "written");
        assert_eq!(ev["n"], 7, "the line's own fields: {ev}");
        let file = ev["file"].as_str().expect("the line's file");
        assert!(
            file.starts_with('/') && file.ends_with("/out/picture.png"),
            "the full path the program wrote: {file}"
        );
        until("the file is stored", || store.list().len() == 1).await;
        let rec = &store.list()[0];
        assert_eq!(
            rec.file, "picture.png",
            "the label under the run's output directory"
        );
        assert_eq!(ev["artefact"], rec.id, "{ev}");
        assert!(
            next_event(&mut r.rx_out, 1).await.is_none(),
            "one event for the line and its file"
        );
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    }

    /// A line's full path with a trailing slash on the output directory, or a `.`
    /// part inside it, is the same file as the plain path: held and joined to it.
    #[tokio::test]
    async fn an_absolute_path_with_a_trailing_slash_or_dot_is_joined() {
        for mode in ["abstrailing", "absdot"] {
            let rows = [artefacts_row(
                "fake_artefacts",
                &["--out", "$out_dir", "--settle-ms", "400", mode],
                json!({"patterns": ["*.png"], "settle_ms": 400}),
            )];
            let dir = tempfile::tempdir().unwrap();
            let store = arf_store(dir.path());
            let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
                .with_run_dir(dir.path().join("run"));
            let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
            send_job(&r.tx, 1, 480, 48_000);
            let ev = next_event(&mut r.rx_out, 10).await.expect("an event");
            assert_eq!(ev["text"], "written", "{mode}");
            until("the file is stored", || store.list().len() == 1).await;
            let rec = &store.list()[0];
            assert_eq!(rec.file, "picture.png", "{mode}");
            assert_eq!(ev["artefact"], rec.id, "{mode}: {ev}");
            drop(r.tx);
            assert!(matches!(result_within(r.handle, 10).await, Ok(())));
        }
    }

    /// The output directory itself names no file under it: published as the line
    /// stands, unheld.
    #[tokio::test]
    async fn an_absolute_path_equal_to_the_output_root_is_published_unheld() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "absroot"],
            json!({"patterns": ["*.png"], "settle_ms": 400}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let ev = next_event(&mut r.rx_out, 10).await.expect("an event");
        assert_eq!(ev["text"], "written", "{ev}");
        assert!(
            ev["file"].as_str().is_some_and(|f| f.starts_with('/')),
            "the output directory's own path: {ev}"
        );
        assert!(ev.get("artefact").is_none(), "{ev}");
        assert!(ev.get("artefact_error").is_none(), "{ev}");
        assert!(store.list().is_empty());
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    }

    /// Three lines naming one file before it is stored: only the latest claims it.
    /// The earlier two are published as they stand, without an `artefact` field, so
    /// one stored file makes one event carrying its id, not three.
    #[tokio::test]
    async fn three_lines_naming_one_file_make_one_event_with_the_artefact_id() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "named"],
            json!({"patterns": ["*.png"], "settle_ms": 400}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let mut events = Vec::new();
        for _ in 0..3 {
            events.push(next_event(&mut r.rx_out, 10).await.expect("a line's event"));
        }
        until("the file is stored", || store.list().len() == 1).await;
        let rec = &store.list()[0];
        assert_eq!(rec.file, "page.png");
        let claimed: Vec<&Value> = events
            .iter()
            .filter(|ev| ev["artefact"].as_str() == Some(rec.id.as_str()))
            .collect();
        assert_eq!(claimed.len(), 1, "one line claims the file: {events:?}");
        assert_eq!(claimed[0]["text"], "done", "the latest line: {events:?}");
        for ev in &events[..2] {
            assert_eq!(ev["file"], "page.png", "{ev}");
            assert!(ev.get("artefact").is_none(), "published as it stands: {ev}");
            assert!(ev.get("artefact_error").is_none(), "{ev}");
        }
        assert_eq!(events[0]["text"], "start", "{events:?}");
        assert_eq!(events[1]["text"], "progress", "{events:?}");
        assert!(
            next_event(&mut r.rx_out, 1).await.is_none(),
            "one event a line"
        );
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    }

    /// An absolute path that is not under the run's own output directory is published
    /// as the line stands, unheld: a `..` inside it, a path elsewhere, and a sibling
    /// directory whose name shares the output's prefix are each still not the run's
    /// file.
    #[tokio::test]
    async fn an_absolute_path_outside_the_output_is_published_unheld() {
        for mode in ["absparent", "abssibling", "abselsewhere"] {
            let rows = [artefacts_row(
                "fake_artefacts",
                &["--out", "$out_dir", "--settle-ms", "400", mode],
                json!({"patterns": ["*.png"], "settle_ms": 400}),
            )];
            let dir = tempfile::tempdir().unwrap();
            let store = arf_store(dir.path());
            let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
                .with_run_dir(dir.path().join("run"));
            let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
            send_job(&r.tx, 1, 480, 48_000);
            let ev = next_event(&mut r.rx_out, 10).await.expect("an event");
            assert_eq!(ev["text"], "written", "{mode}");
            assert!(
                ev["file"].as_str().is_some_and(|f| f.starts_with('/')),
                "{mode}: the full path the program wrote: {ev}"
            );
            assert!(
                ev.get("artefact").is_none(),
                "{mode}: published as it stands, not held: {ev}"
            );
            assert!(ev.get("artefact_error").is_none(), "{mode}: {ev}");
            assert!(store.list().is_empty(), "{mode}");
            drop(r.tx);
            assert!(matches!(result_within(r.handle, 10).await, Ok(())));
        }
    }

    /// A file stored first, then the line a second later: the line is the event, with
    /// the artefact's id, and no second event is made.
    #[tokio::test]
    async fn a_file_then_its_line_a_second_later_is_one_event_the_lines() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "2000", "filefirst"],
            json!({"patterns": ["*.png"], "settle_ms": 2000}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let ev = next_event(&mut r.rx_out, 10).await.expect("an event");
        assert_eq!(
            ev["text"], "written",
            "the line's event, not the file's own"
        );
        assert_eq!(store.list().len(), 1);
        assert_eq!(ev["artefact"], store.list()[0].id, "{ev}");
        assert!(
            next_event(&mut r.rx_out, 1).await.is_none(),
            "one event, the line's"
        );
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    }

    /// A line naming a file that never appears is published as it stands, with no
    /// `artefact_error`; the run's context notes the label as missing.
    #[tokio::test]
    async fn a_line_naming_a_file_that_never_appears_is_published_and_noted() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "never"],
            json!({"patterns": ["*.png"], "settle_ms": 400}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
        let ev = next_event(&mut r.rx_out, 10).await.expect("an event");
        assert_eq!(ev["file"], "missing.png");
        assert!(ev.get("artefact").is_none(), "{ev}");
        assert!(ev.get("artefact_error").is_none(), "{ev}");
        assert!(store.list().is_empty());
        let noted = r.context.lock().unwrap()["external"]["artefacts"].clone();
        assert_eq!(noted["missing"], 1, "{noted}");
        assert_eq!(noted["last_missing"], "missing.png", "{noted}");
    }

    /// A wrapper's start line names the file while only its `.part` exists, and the
    /// part outlasts the settle and the grace: every line arrives at once, in print
    /// order, without an `artefact` or an error; the done line, after the rename,
    /// carries the id.
    #[tokio::test]
    async fn lines_naming_a_file_whose_part_is_in_progress_arrive_in_order() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "slowpart"],
            json!({"patterns": ["*.png"], "settle_ms": 400}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let started = std::time::Instant::now();
        let mut events = Vec::new();
        for n in 0..3 {
            let ev = next_event(&mut r.rx_out, 12).await.expect("a line's event");
            events.push(ev);
            if n == 0 {
                assert!(
                    started.elapsed() < Duration::from_secs(2),
                    "the start line was held past the part: {:?}",
                    started.elapsed()
                );
            }
        }
        let texts: Vec<&str> = events.iter().filter_map(|e| e["event"].as_str()).collect();
        assert_eq!(texts, ["start", "progress", "done"], "{events:?}");
        for ev in &events[..2] {
            assert!(ev.get("artefact").is_none(), "published as it stands: {ev}");
            assert!(ev.get("artefact_error").is_none(), "{ev}");
        }
        until("the file is stored", || store.list().len() == 1).await;
        let rec = &store.list()[0];
        assert_eq!(events[2]["artefact"], rec.id, "{}", events[2]);
        assert_eq!(
            events
                .iter()
                .filter(|e| e["artefact"].as_str() == Some(rec.id.as_str()))
                .count(),
            1,
            "one line claims the id: {events:?}"
        );
        assert!(
            next_event(&mut r.rx_out, 1).await.is_none(),
            "one event a line"
        );
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    }

    /// The start line names the file, then file-less progress lines, while its `.part`
    /// appears only after the settle, the grace and two more seconds: every event is
    /// in print order, no event carries an `artefact_error`, and the done line, after
    /// the rename, carries the one id.
    #[tokio::test]
    async fn a_late_part_keeps_print_order_and_publishes_no_error() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "latepart"],
            json!({"patterns": ["*.png"], "settle_ms": 400}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let mut events = Vec::new();
        for _ in 0..4 {
            events.push(next_event(&mut r.rx_out, 20).await.expect("an event"));
        }
        let texts: Vec<&str> = events.iter().filter_map(|e| e["event"].as_str()).collect();
        assert_eq!(
            texts,
            ["start", "progress 1", "progress 2", "done"],
            "{events:?}"
        );
        for ev in &events {
            assert!(
                ev.get("artefact_error").is_none(),
                "a held line published an error: {ev}"
            );
        }
        for ev in &events[..3] {
            assert!(ev.get("artefact").is_none(), "published as it stands: {ev}");
        }
        until("the file is stored", || store.list().len() == 1).await;
        let rec = &store.list()[0];
        assert_eq!(events[3]["artefact"], rec.id, "{}", events[3]);
        assert_eq!(
            events
                .iter()
                .filter(|e| e["artefact"].as_str() == Some(rec.id.as_str()))
                .count(),
            1,
            "one line claims the id: {events:?}"
        );
        assert!(
            next_event(&mut r.rx_out, 1).await.is_none(),
            "one event a line"
        );
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 20).await, Ok(())));
    }

    /// A killed program's settled file is stored, and a `picture.png.part` beside it
    /// is not.
    #[tokio::test]
    async fn a_killed_programs_settled_file_is_stored_and_its_part_is_not() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "killed"],
            json!({"patterns": ["*.png"], "settle_ms": 400}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        until("the settled file is stored", || store.list().len() == 1).await;
        let rec = &store.list()[0];
        assert_eq!(rec.file, "picture.png");
        assert_eq!(rec.bytes, 64);
        // A `.part` is in progress by contract, not a file skipped for its name.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let skipped = r.context.lock().unwrap()["external"]["artefacts"]["skipped"].clone();
        assert!(
            skipped.get("name").is_none(),
            "a part file is not a skip: {skipped}"
        );
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        assert_eq!(store.list().len(), 1, "the part file was stored too");
    }

    /// The hold expires, then the line comes: two events with one id, one file in the
    /// store.
    #[tokio::test]
    async fn a_line_after_the_hold_expired_publishes_with_the_same_id() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "1000", "holdline"],
            json!({"patterns": ["*.png"], "settle_ms": 1000}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let first = next_event(&mut r.rx_out, 10)
            .await
            .expect("the file's own event");
        let second = next_event(&mut r.rx_out, 10)
            .await
            .expect("the line's event");
        assert_eq!(second["text"], "written");
        assert_eq!(first["artefact"], second["artefact"], "{first} {second}");
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
        let list = store.list();
        assert_eq!(list.len(), 1, "the file was stored twice");
        assert_eq!(list[0].file, "picture.png");
    }

    /// The job is stopped 500 ms after the file is written, inside the settle time:
    /// the file is in the store.
    #[tokio::test]
    async fn a_run_stopped_inside_the_settle_time_stores_the_file() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "2000", "plain"],
            json!({"patterns": ["*.png"], "settle_ms": 2000}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        tokio::time::sleep(Duration::from_millis(500)).await;
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        until("the file is stored", || {
            store.list().iter().any(|rec| rec.file == "picture.png")
        })
        .await;
    }

    /// Subdirectories: with patterns `*.json` and `*/*.png`, three records, with
    /// `file` `a (b)/two.png`, `a/one.png` and `top.json`, their events in that
    /// order; the linked directory and the deeper file are not stored.
    #[tokio::test]
    async fn subdirectories_are_swept_only_as_far_as_the_patterns_reach() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "subdirs"],
            json!({"patterns": ["*.json", "*/*.png"], "settle_ms": 400}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        until("three files are stored", || store.list().len() == 3).await;
        let files: Vec<String> = store.list().into_iter().map(|rec| rec.file).collect();
        assert_eq!(
            files,
            ["a (b)/two.png", "a/one.png", "top.json"],
            "{files:?}"
        );
        for file in &files {
            let ev = next_event(&mut r.rx_out, 10).await.expect("an event");
            assert_eq!(ev["file"], *file, "{ev}");
            assert!(ev["artefact"].is_string(), "{ev}");
        }
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
    }

    /// `when: exit`, a clean exit: the fake writes `a/one.png`, reads it back two
    /// settle times later (it exits 3 if the file is gone), then exits 0: the file
    /// was not moved while it ran, and is in the store after.
    #[tokio::test]
    async fn when_exit_a_file_is_not_moved_while_the_program_reads_it() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "exitread"],
            json!({"patterns": ["*/*.png"], "settle_ms": 400, "when": "exit"}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        drop(r.tx);
        assert!(
            matches!(result_within(r.handle, 10).await, Ok(())),
            "the program read its file back"
        );
        until("the file is stored", || {
            store.list().iter().any(|rec| rec.file == "a/one.png")
        })
        .await;
    }

    /// `when: exit`, a kill: the fake writes half of `a/one.png` and sleeps; the job
    /// is stopped: the store is empty and the context notes one file left.
    #[tokio::test]
    async fn when_exit_a_killed_program_leaves_one_file_noted() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "exitkill"],
            json!({"patterns": ["*/*.png"], "settle_ms": 400, "when": "exit"}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(
            store.list().is_empty(),
            "the file was moved while the program ran"
        );
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        assert!(store.list().is_empty());
        assert_eq!(
            r.context.lock().unwrap()["external"]["artefacts"]["left"],
            1
        );
    }

    /// `when: exit`, exit 3: the store is empty.
    #[tokio::test]
    async fn when_exit_an_exit_3_stores_nothing() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "exit3"],
            json!({"patterns": ["*/*.png"], "settle_ms": 400, "when": "exit"}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let out = result_within(r.handle, 10).await;
        assert!(matches!(out, Err(StageError::Failed(_))), "{out:?}");
        assert!(store.list().is_empty());
    }

    /// The output directory itself, swapped for a link by its program, is refused
    /// as a linked entry is: nothing under it is stored, and the skip is counted
    /// under the same bucket.
    #[tokio::test]
    async fn a_linked_output_directory_is_refused_as_a_link() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "rootlink"],
            json!({"patterns": ["*.png"], "settle_ms": 400}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        until("the linked root is noted", || {
            r.context.lock().unwrap()["external"]["artefacts"]["skipped"]["symlink"] == json!(1)
        })
        .await;
        assert!(
            store.list().is_empty(),
            "stored a file the program never wrote under its output directory"
        );
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
    }

    /// A line naming a file that never appears does not wait for its run to end:
    /// past the settle time and a grace it publishes itself as it stands, with no
    /// error, while its program still runs; the run's context notes it missing.
    #[tokio::test]
    async fn a_line_whose_file_never_appears_publishes_while_its_program_runs() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "never"],
            json!({"patterns": ["*.png"], "settle_ms": 400}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let ev = next_event(&mut r.rx_out, 10).await.expect("an event");
        assert_eq!(ev["file"], "missing.png", "{ev}");
        assert!(ev.get("artefact").is_none(), "{ev}");
        assert!(ev.get("artefact_error").is_none(), "{ev}");
        assert!(
            !r.handle.is_finished(),
            "the program ended before its line's deadline"
        );
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
        assert!(store.list().is_empty());
        let noted = r.context.lock().unwrap()["external"]["artefacts"].clone();
        assert_eq!(noted["missing"], 1, "{noted}");
        assert_eq!(noted["last_missing"], "missing.png", "{noted}");
    }

    /// A line naming a file the sweep saw, which then vanished before it settled,
    /// does not hold its line (and the lines behind it) until the run ends: at its
    /// deadline it publishes as it stands, and a second picture's line publishes
    /// after it, in print order, with its own artefact's id.
    #[tokio::test]
    async fn a_line_whose_seen_file_vanished_publishes_in_order_and_frees_the_rest() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "vanished"],
            json!({"patterns": ["*.png"], "settle_ms": 400}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let first = next_event(&mut r.rx_out, 10)
            .await
            .expect("the vanished file's line");
        let second = next_event(&mut r.rx_out, 10)
            .await
            .expect("the second picture's line");
        assert_eq!(first["file"], "disappears.png", "{first}");
        assert_eq!(first["text"], "start", "{first}");
        assert!(
            first.get("artefact").is_none(),
            "published as it stands: {first}"
        );
        assert!(first.get("artefact_error").is_none(), "{first}");
        assert_eq!(second["file"], "second.png", "{second}");
        assert_eq!(second["text"], "done", "{second}");
        let id = second["artefact"]
            .as_str()
            .unwrap_or_else(|| panic!("the second picture's id: {second}"));
        assert!(
            store
                .list()
                .iter()
                .any(|rec| rec.id == id && rec.file == "second.png"),
            "the done line names the stored second picture: {second}"
        );
        assert!(
            !r.handle.is_finished(),
            "both lines published while the program still ran"
        );
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
        let noted = r.context.lock().unwrap()["external"]["artefacts"].clone();
        assert_eq!(noted["missing"], 1, "{noted}");
        assert_eq!(noted["last_missing"], "disappears.png", "{noted}");
    }

    /// A cancelled run's last sweep is bounded: past its caller's deadline it stops
    /// between files, notes in its job's context that it stopped, and the run ends
    /// with what was stored by then.
    #[tokio::test]
    async fn a_cancelled_runs_last_sweep_is_bounded_and_notes_that_it_stopped() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &[
                "--out",
                "$out_dir",
                "--settle-ms",
                "60000",
                "--files",
                "8000",
                "burst",
            ],
            json!({"patterns": ["*.png"], "settle_ms": 60000}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let run = dir.path().join("run");
        until("the program wrote its files", || count_pngs(&run) == 8000).await;
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 30).await,
            Err(StageError::Cancelled)
        ));
        let noted = r.context.lock().unwrap()["external"]["artefacts"]["deadline"].clone();
        assert_eq!(noted, json!(true), "the sweep's deadline was not noted");
        let stored = store.list().len();
        assert!(
            stored > 0 && stored < 8000,
            "the last sweep stored {stored} of 8000 files"
        );
    }

    /// `when: exit` with a program that is killed after its input closed: its
    /// child's own exit status — killed, not 0 — decides, so nothing is stored
    /// and the file it had written is counted as left.
    #[tokio::test]
    async fn when_exit_a_program_killed_after_its_input_closed_stores_nothing() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "exitkill"],
            json!({"patterns": ["*/*.png"], "settle_ms": 400, "when": "exit"}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        drop(r.tx);
        assert!(
            matches!(result_within(r.handle, 30).await, Ok(())),
            "the run ended as its runner reads it"
        );
        assert!(
            store.list().is_empty(),
            "stored the file of a program that was killed"
        );
        assert_eq!(
            r.context.lock().unwrap()["external"]["artefacts"]["left"],
            1
        );
    }

    /// `when: exit` with a program that exits 0 while its input is still open:
    /// its own exit status decides, so the file it left is stored, the run's
    /// own error at its unclosed input apart.
    #[tokio::test]
    async fn when_exit_a_program_exiting_0_with_its_input_open_stores_its_file() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "exitopen"],
            json!({"patterns": ["*/*.png"], "settle_ms": 400, "when": "exit"}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let out = result_within(r.handle, 10).await;
        assert!(matches!(out, Err(StageError::Failed(_))), "{out:?}");
        until("the file is stored", || {
            store.list().iter().any(|rec| rec.file == "a/one.png")
        })
        .await;
    }

    /// `when: exit` with a program that prints its line naming `a/one.png`,
    /// writes the file, then runs on past the settle and the grace before it
    /// exits 0: the line does not publish itself with a null artefact while
    /// the program runs — it is held until the last sweep stores the file, and
    /// the two make one event carrying the artefact's id.
    #[tokio::test]
    async fn when_exit_a_line_is_held_until_its_program_exits() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "exithold"],
            json!({"patterns": ["*/*.png"], "settle_ms": 400, "when": "exit"}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let ev = next_event(&mut r.rx_out, 10).await.expect("an event");
        assert_eq!(ev["file"], "a/one.png", "{ev}");
        assert!(
            ev["artefact"].is_string(),
            "the line published itself with a null artefact before its exit's sweep: {ev}"
        );
        assert!(
            next_event(&mut r.rx_out, 1).await.is_none(),
            "one event, the line's, with its artefact's id: {ev}"
        );
        let out = result_within(r.handle, 10).await;
        assert!(matches!(out, Err(StageError::Failed(_))), "{out:?}");
    }

    /// `when: exit` with a program that prints its line naming `a/one.png`,
    /// writes the file, then exits 3: nothing is taken, so the line is published
    /// as it stands and the run's context notes the label missing.
    #[tokio::test]
    async fn when_exit_an_exit_3_publishes_its_held_line_as_it_stands() {
        let rows = [artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "exit3line"],
            json!({"patterns": ["*/*.png"], "settle_ms": 400, "when": "exit"}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let ev = next_event(&mut r.rx_out, 10).await.expect("an event");
        assert_eq!(ev["file"], "a/one.png", "{ev}");
        assert!(ev.get("artefact").is_none(), "{ev}");
        assert!(ev.get("artefact_error").is_none(), "{ev}");
        assert!(
            next_event(&mut r.rx_out, 1).await.is_none(),
            "one event, the line's: {ev}"
        );
        let out = result_within(r.handle, 10).await;
        assert!(matches!(out, Err(StageError::Failed(_))), "{out:?}");
        assert!(store.list().is_empty());
        let noted = r.context.lock().unwrap()["external"]["artefacts"].clone();
        assert_eq!(noted["missing"], 1, "{noted}");
        assert_eq!(noted["last_missing"], "a/one.png", "{noted}");
    }

    #[tokio::test]
    async fn a_run_cancelled_while_connecting_still_sweeps_its_files() {
        let mut r = artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "2000", "plain"],
            json!({"patterns": ["*.png"], "settle_ms": 2000}),
        );
        r["decoder"]["output"] = json!({
            "via": "tcp",
            "port": "$port",
            "parser": "json_lines"
        });
        let rows = [r];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        tokio::time::sleep(Duration::from_millis(600)).await;
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        until("the file is stored", || {
            store.list().iter().any(|rec| rec.file == "picture.png")
        })
        .await;
    }

    /// A row whose output maps only `text` keeps its line's link to the artefact:
    /// the label is the line's own `file`, read before the map filters the fields,
    /// and no constant or extra field can make the link in its place.
    #[tokio::test]
    async fn a_line_through_a_fields_map_keeps_its_artefacts_link() {
        let mut r = artefacts_row(
            "fake_artefacts",
            &["--out", "$out_dir", "--settle-ms", "400", "linefirst"],
            json!({"patterns": ["*.png"], "settle_ms": 400}),
        );
        r["decoder"]["output"]["fields"] = json!({"text": "/text"});
        r["event"]["schema"]["properties"] = json!({"text": {"type": "string"}});
        r["event"]["summary"] = json!("{text}");
        let rows = [r];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_artefacts(stage, "fake_artefacts", store.clone());
        send_job(&r.tx, 1, 480, 48_000);
        let ev = next_event(&mut r.rx_out, 10).await.expect("an event");
        assert_eq!(ev["text"], "written", "{ev}");
        assert!(
            ev.get("file").is_none(),
            "the map keeps only the fields it names: {ev}"
        );
        until("the file is stored", || store.list().len() == 1).await;
        let list = store.list();
        assert_eq!(ev["artefact"], list[0].id, "{ev}");
        assert!(
            next_event(&mut r.rx_out, 1).await.is_none(),
            "one event, the line's"
        );
        drop(r.tx);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    }

    /// How many `.png` files sit under `root`, at any depth.
    fn count_pngs(root: &Path) -> usize {
        let Ok(entries) = std::fs::read_dir(root) else {
            return 0;
        };
        let mut n = 0;
        for e in entries.flatten() {
            let p = e.path();
            n += match p.is_dir() {
                true => count_pngs(&p),
                false => usize::from(p.extension().is_some_and(|x| x == "png")),
            };
        }
        n
    }

    /// A program that ends its own run (`decoder.ends`, plan 56 task 25): its exit 0
    /// while its input is open is the run's normal end, not a failure — the run's
    /// output drained, its last artefact sweep run and the job's context noted
    /// `ended`. The tests below run `fake_artefacts`, whose `end` mode exits 0 a
    /// second in without reading its input.
    ///
    /// A run of an `ends` row (its `decoder.ends` set to `ends`), its program run in
    /// `mode`'s mode, and the store keeping what it sweeps. The run's directory is
    /// returned too, for it must outlive the run: dropped early, it takes the
    /// program's output directory with it.
    async fn start_ends(
        mode: &str,
        ends: bool,
    ) -> (Running, Arc<ArtefactStore>, tempfile::TempDir) {
        let args = ["--out", "$out_dir", "--settle-ms", "400", mode];
        let mut row = artefacts_row(
            "fake_ends",
            &args,
            json!({"patterns": ["a/*.png"], "settle_ms": 400, "when": "exit"}),
        );
        row["decoder"]["ends"] = ends.into();
        let rows = [row];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_artefacts(stage, "fake_ends", store.clone());
        (r, store, dir)
    }

    /// With `ends`, a program that exits 0 while its input is open ends its own run:
    /// the run ends cleanly, its context notes `ended` and the file it wrote is
    /// stored by the last sweep. Its input stays open throughout: the sender is
    /// held, never dropped, so the exit is the program's own ending and not the
    /// input's.
    #[tokio::test]
    async fn a_program_with_ends_that_exits_0_with_its_input_open_ends_its_run() {
        let (r, store, _dir) = start_ends("end", true).await;
        send_job(&r.tx, 400, 480, 48_000);
        assert!(
            matches!(result_within(r.handle, 10).await, Ok(())),
            "the program's exit 0 failed the run"
        );
        assert_eq!(
            r.context.lock().unwrap()["ended"],
            "the program finished",
            "the run's end was not noted: {:?}",
            r.notes.lock().unwrap()
        );
        until("the file is stored", || {
            store.list().iter().any(|rec| rec.file == "a/one.png")
        })
        .await;
    }

    /// With `ends`, a program that exits 3 with its input open still fails the run:
    /// only the clean exit is the run's end.
    #[tokio::test]
    async fn a_program_with_ends_that_exits_3_with_its_input_open_fails_its_run() {
        let (r, store, _dir) = start_ends("exit3", true).await;
        send_job(&r.tx, 1, 480, 48_000);
        let out = result_within(r.handle, 10).await;
        assert!(matches!(out, Err(StageError::Failed(_))), "{out:?}");
        assert!(
            r.context.lock().unwrap()["ended"].is_null(),
            "a failed run was noted ended: {:?}",
            r.notes.lock().unwrap()
        );
        assert!(store.list().is_empty());
    }

    /// Without `ends`, a program that exits 0 with its input open fails the run, as
    /// it always has (see the `when: exit` tests above).
    #[tokio::test]
    async fn a_program_without_ends_that_exits_0_with_its_input_open_fails_its_run() {
        let (r, _store, _dir) = start_ends("end", false).await;
        send_job(&r.tx, 400, 480, 48_000);
        let out = result_within(r.handle, 10).await;
        assert!(matches!(out, Err(StageError::Failed(_))), "{out:?}");
        assert!(
            r.context.lock().unwrap()["ended"].is_null(),
            "clean exit was noted ended: {:?}",
            r.notes.lock().unwrap()
        );
    }

    /// With `ends`, a program that stops reading its input for eight seconds before
    /// it exits 0 — its own timeout (SatDump's among them), outlasting the grace the
    /// run gives an end — ends its run the same way, and the context counts the
    /// input it dropped.
    #[tokio::test]
    async fn a_program_with_ends_that_stops_reading_ends_counting_the_input_it_dropped() {
        let (r, _store, _dir) = start_ends("endhold", true).await;
        send_job(&r.tx, 400, 480, 48_000);
        assert!(
            matches!(result_within(r.handle, 20).await, Ok(())),
            "the program's held exit 0 failed the run"
        );
        assert_eq!(
            r.context.lock().unwrap()["ended"],
            "the program finished",
            "the run's end was not noted: {:?}",
            r.notes.lock().unwrap()
        );
        let dropped = r.context.lock().unwrap()["input"]["skipped_frames"].clone();
        assert!(
            dropped.as_u64().is_some_and(|n| n > 0),
            "the input the program dropped was not counted: {dropped}"
        );
    }

    /// A run of an `ends` row (its `decoder.ends` set) whose program exits before it
    /// opens its TCP output port, run in `mode`'s mode: the same run as
    /// [`start_ends`], its events on a port the program never connects to. The
    /// connect window's answer is the child's own exit, and what that exit makes of
    /// the run is what the tests below hold it to.
    async fn start_ends_tcp(
        mode: &str,
        ends: bool,
    ) -> (Running, Arc<ArtefactStore>, tempfile::TempDir) {
        let args = ["--out", "$out_dir", "--settle-ms", "400", mode];
        let mut row = artefacts_row(
            "fake_ends_tcp",
            &args,
            json!({"patterns": ["a/*.png"], "settle_ms": 400, "when": "exit"}),
        );
        row["decoder"]["ends"] = ends.into();
        row["decoder"]["output"] = json!({"via": "tcp", "port": "$port", "parser": "json_lines"});
        let rows = [row];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_artefacts(stage, "fake_ends_tcp", store.clone());
        (r, store, dir)
    }

    /// With `ends`, a program that exits 0 before it opens its TCP output port — the
    /// connect window closed by the child's own exit, the port itself never opened —
    /// ends its run there too: the run's normal end, the job's context noted `ended`
    /// and the file the program wrote taken by the final sweep.
    #[tokio::test]
    async fn a_program_with_ends_that_exits_0_before_its_tcp_port_opens_ends_its_run() {
        let (r, store, _dir) = start_ends_tcp("end", true).await;
        send_job(&r.tx, 400, 480, 48_000);
        assert!(
            matches!(result_within(r.handle, 20).await, Ok(())),
            "the program's exit 0 before its port failed the run"
        );
        assert_eq!(
            r.context.lock().unwrap()["ended"],
            "the program finished",
            "the run's end was not noted: {:?}",
            r.notes.lock().unwrap()
        );
        until("the file is stored", || {
            store.list().iter().any(|rec| rec.file == "a/one.png")
        })
        .await;
    }

    /// With `ends`, a program that exits 3 before it opens its TCP output port still
    /// fails its run, named with its own exit and not the port it never opened: only
    /// the clean exit is the run's end.
    #[tokio::test]
    async fn a_program_with_ends_that_exits_3_before_its_tcp_port_opens_fails_its_run() {
        let (r, store, _dir) = start_ends_tcp("exit3", true).await;
        send_job(&r.tx, 1, 480, 48_000);
        match result_within(r.handle, 20).await {
            Err(StageError::Failed(m)) => {
                assert!(m.contains("exited with 3"), "{m}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        assert!(
            r.context.lock().unwrap()["ended"].is_null(),
            "a failed run was noted ended: {:?}",
            r.notes.lock().unwrap()
        );
        assert!(store.list().is_empty());
    }
}

/// intercept-rx 0.2.0's line for the `dsc_decode` row's own synthesised individual call,
/// recorded from the real wrapper run as the shipped entry runs it (plan 56, task 12):
/// one line a call, the second call's ground truth beside it in the row's fixture.
const INTERCEPT_DSC: &str = r#"{"type": "dsc", "format": 120, "format_text": "INDIVIDUAL", "category": "ROUTINE", "source_mmsi": "999000002", "dest_mmsi": "999000001", "telecommands": [{"code": 118, "name": "TEST"}, {"code": 126, "name": "NO_INFORMATION"}], "eos": 127, "eos_text": "NO_ACKNOWLEDGEMENT_REQUIRED"}"#;

/// Its line for the row fixture's second call, the distress alert with its position at
/// the demo station, recorded the same way: the position maps the right way round, the
/// southern latitude negative and the eastern longitude positive.
const INTERCEPT_DSC_DISTRESS: &str = r#"{"type": "dsc", "format": 112, "format_text": "DISTRESS", "category": "DISTRESS", "source_mmsi": "999000003", "nature": 107, "nature_text": "UNDESIGNATED", "position": {"lat": -27.383333, "lon": 153.116667, "lat_text": "27°23'S", "lon_text": "153°07'E", "position_uncertain": false, "position_issue": null}, "time_utc": "03:42", "telecommands": [], "eos": 127, "eos_text": "NO_ACKNOWLEDGEMENT_REQUIRED"}"#;

/// Its line for the `morse_decode` row's own synthesised CQ call, recorded the same way:
/// one line a run of text, the tuning stroke before it read as the word `T`, with the
/// speed and tone it measured. The tone is a whole number of hertz: 0.2.1 rounds it.
const INTERCEPT_MORSE: &str = r#"{"type": "morse", "text": "T CQ CQ TEST DE N0CALL K", "wpm": 13.4, "tone_hz": 700, "snr_db": 27.5}"#;

/// One recorded line through the shipped `handlers/intercept.json`'s `dsc_decode` or
/// `morse_decode` entry, with its row: the entry's input, demodulator, output and field
/// map are the files'; only the program is the fake's. `iq_rate_hz` is the rate the IQ
/// frames carry, the fixture's own; the entry's demodulator resamples from it to the
/// audio rate the program reads.
async fn one_intercept_line(mode: &str, line: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../handlers/intercept.json");
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("handlers/intercept.json: {e}"));
    let mut file: Value = serde_json::from_str(&text).expect("the file parses");
    assert_eq!(file["id"], "intercept");
    let dir = tempfile::tempdir().unwrap();
    let lines = dir.path().join("intercept-lines");
    std::fs::write(&lines, format!("{line}\n")).unwrap();
    file["programs"] = json!([fake("fake_lines").display().to_string()]);
    file["modes"][mode]["args"] = json!(["--lines-file", lines.display().to_string()]);
    file.as_object_mut().unwrap().remove("version");
    let modes = dir.path().join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    let row = match mode {
        "dsc_decode" => include_str!("../../../modes/dsc_decode.json"),
        "morse_decode" => include_str!("../../../modes/morse_decode.json"),
        _ => unreachable!("the entry's two modes"),
    };
    std::fs::write(modes.join(format!("{mode}.json")), row).unwrap();
    let handlers = dir.path().join("handlers");
    std::fs::create_dir_all(&handlers).unwrap();
    std::fs::write(handlers.join("intercept.json"), file.to_string()).unwrap();
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    stages.register(Arc::new(ExternalDecodeStage::deferred(
        ModesHandle::default(),
    )));
    let reg = ModeRegistry::load_with(&stages, Some(&modes), Some(&handlers));
    let id = match mode {
        "dsc_decode" => "dsc",
        "morse_decode" => "morse",
        _ => unreachable!("the entry's two modes"),
    };
    let h = reg.handler(mode, "intercept").expect("intercept serves it");
    assert_eq!(h.state, ModeState::Ready, "{:?}", h.reason);
    // The entry's audio input at the program's own rate takes the frames as they
    // are sent; the demodulator itself is the row check's to prove.
    let audio_rate_hz = reg.program_block(mode, "intercept").unwrap().input.rate_hz;
    let stage = ExternalDecodeStage::new(Arc::new(reg));
    let mut r = start_params(stage, json!({"mode": mode, "handler": "intercept"}), false);
    // fake_lines writes its lines after 1024 bytes of audio have arrived.
    for _ in 0..4 {
        r.tx.send(audio_frame(480, audio_rate_hz)).unwrap();
    }
    let v = next_event(&mut r.rx_out, 10)
        .await
        .expect("the line's event");
    assert_eq!(v["protocol"], id, "{v}");
    assert_eq!(v["handler"], "intercept", "{v}");
    drop(r.tx);
    assert!(matches!(result_within(r.handle, 10).await, Ok(())));
    v
}

/// The shipped `handlers/intercept.json` decodes DSC through the row's own demodulator,
/// NBFM at the deviation of VHF channel 70, and maps the line's fields into the event
/// (plan 56, task 13). The IQ frames carry the row fixture's 16 kHz rate.
#[tokio::test]
async fn the_shipped_intercept_entry_runs_dsc() {
    let v = one_intercept_line("dsc_decode", INTERCEPT_DSC).await;
    assert_eq!(v["format_text"], "INDIVIDUAL", "{v}");
    assert_eq!(v["category"], "ROUTINE", "{v}");
    assert_eq!(v["source_mmsi"], "999000002", "{v}");
    assert_eq!(v["dest_mmsi"], "999000001", "{v}");
    assert_eq!(v["eos_text"], "NO_ACKNOWLEDGEMENT_REQUIRED", "{v}");
    // The individual call carries no position: the mapped fields stay absent.
    assert!(v.get("lat").is_none() && v.get("lon").is_none(), "{v}");
    // Its telecommands are named under `extra`, not the row's schema.
    assert_eq!(
        v["telecommands"],
        json!([{"code": 118, "name": "TEST"}, {"code": 126, "name": "NO_INFORMATION"}]),
        "{v}"
    );
}

/// The shipped `handlers/intercept.json` maps a distress alert's position the right way
/// round: the southern latitude reads negative, the eastern longitude positive, and each
/// holds its own magnitude, the fixture's demo-station position (plan 56, task 13).
#[tokio::test]
async fn the_shipped_intercept_entry_maps_a_distress_position() {
    let v = one_intercept_line("dsc_decode", INTERCEPT_DSC_DISTRESS).await;
    assert_eq!(v["format_text"], "DISTRESS", "{v}");
    assert_eq!(v["nature_text"], "UNDESIGNATED", "{v}");
    assert_eq!(v["source_mmsi"], "999000003", "{v}");
    // The right way round: south is negative, east positive, and neither holds the
    // other's value.
    let (lat, lon) = (
        v["lat"].as_f64().expect("lat"),
        v["lon"].as_f64().expect("lon"),
    );
    assert!((lat + 27.383_333).abs() < 1e-4, "{v}");
    assert!((lon - 153.116_667).abs() < 1e-4, "{v}");
    assert!(lat < 0.0 && lon > 0.0, "{v}");
}

/// The shipped `handlers/intercept.json` decodes Morse through the row's own
/// demodulator, upper-sideband SSB, and maps the line's fields into the event (plan 56,
/// task 13). The IQ frames carry the row fixture's 7350 Hz rate, a third of the audio's.
#[tokio::test]
async fn the_shipped_intercept_entry_runs_morse() {
    let v = one_intercept_line("morse_decode", INTERCEPT_MORSE).await;
    assert_eq!(v["text"], "T CQ CQ TEST DE N0CALL K", "{v}");
    assert_eq!(v["wpm"], 13.4, "{v}");
    assert_eq!(v["tone_hz"], 700, "{v}");
    // The signal-to-noise ratio it measured is named under `extra`.
    assert_eq!(v["snr_db"], 27.5, "{v}");
}

/// Plan 56, task 25b: a program asked to finish by a signal, as its row's `finish`
/// block asks. The fake (`fake_finish`, zeta-ext's) ignores the end of its input and
/// finishes only when signalled: `--finish-ms` is how long its finishing takes, within
/// its row's grace or not. Its sweep is `when: exit`, so a program that exits 0 is the
/// run's clean end, killed or not.
mod finish {
    use super::*;

    /// A program row `id` running `fake_finish`, which needs `finish_ms` to finish
    /// once signalled, asked to finish by its row's `finish` block given whole.
    fn finish_row(finish: Value, finish_ms: u64) -> Value {
        row_with_args(
            &["--out", "$out_dir", "--finish-ms", &finish_ms.to_string()],
            finish,
        )
    }

    /// [`finish_row`] over the mode `ignore`, a program that ignores its ask.
    fn finish_row_ignoring(finish: Value) -> Value {
        row_with_args(
            &["--out", "$out_dir", "--finish-ms", "10000", "ignore"],
            finish,
        )
    }

    /// [`finish_row`] over the mode `child`, a program whose child holds the output
    /// directory open and finishes beside it.
    fn finish_row_with_child(finish: Value) -> Value {
        row_with_args(
            &["--out", "$out_dir", "--finish-ms", "300", "child"],
            finish,
        )
    }

    /// A program row running `fake_finish` with `args`, its `decoder.finish` block
    /// `finish` and an exit sweep of `a/*.png`.
    fn row_with_args(args: &[&str], finish: Value) -> Value {
        let mut r = row(
            "fake_finish",
            &fake("fake_finish"),
            args,
            "cs16",
            48_000,
            "stdin",
            "stdout",
            "json_lines",
            "{text} #{n}",
            json!({"text": {"type": "string"}, "n": {"type": "integer"}}),
        );
        r["decoder"]["finish"] = finish;
        r["decoder"]["artefacts"] = json!({"patterns": ["a/*.png"], "when": "exit"});
        r
    }

    /// The store the sweep keeps artefacts in, beside the run's directory.
    fn arf_store(dir: &Path) -> Arc<ArtefactStore> {
        ArtefactStore::open(dir, BurstPolicy::default()).unwrap()
    }

    /// A run of a finish row: like [`start`], with the artefact store `store` in the
    /// context (what the sweep writes) and the job's own id, so records name the job.
    fn start_finish(stage: ExternalDecodeStage, mode: &str, store: Arc<ArtefactStore>) -> Running {
        let bus = Arc::new(StreamBus::new(64));
        let out = bus.register(StreamKind::Event, prov());
        let rx_out = bus.subscribe(&out).unwrap();
        let (tx, rx_in) = broadcast::channel(64);
        let context = Arc::new(Mutex::new(json!({})));
        let notes = Arc::new(Mutex::new(Vec::new()));
        let (c, n) = (context.clone(), notes.clone());
        let cancel = CancellationToken::new();
        let run_cancel = cancel.clone();
        let mode = mode.to_string();
        let ctx = StageContext::new(SourceId("s".into()))
            .with_note(Arc::new(move |v: Value| {
                let mut cx = c.lock().unwrap();
                for (k, x) in v.as_object().unwrap() {
                    cx[k] = x.clone();
                }
                n.lock().unwrap().push(v);
            }))
            .with_artefacts(store.clone());
        let b = bus.clone();
        let handle = tokio::spawn(async move {
            stage
                .run(
                    json!({ "mode": mode }),
                    vec![rx_in],
                    vec![out],
                    b,
                    run_cancel,
                    ctx,
                )
                .await
        });
        Running {
            tx,
            rx_out,
            context,
            notes,
            bus,
            packets: None,
            cancel,
            handle,
        }
    }

    /// The input ends, and a program that needs 7 s of its 20 s grace finishes on the
    /// signal: the run ends `Ok` about 7 s in (well within its grace), and its picture
    /// is stored.
    #[tokio::test]
    async fn a_program_asked_to_finish_takes_its_grace_and_stores_its_picture() {
        let rows = [finish_row(
            json!({"signal": "int", "grace_ms": 20000}),
            7000,
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        // The program's first line says its signal handlers are in place: an ask that
        // lands before them is a plain kill, as any signal is to a program not yet
        // ready to take one.
        next_event(&mut r.rx_out, 10).await.expect("the pid line");
        drop(r.tx);
        let t = std::time::Instant::now();
        let out = result_within(r.handle, 30).await;
        assert!(matches!(out, Ok(())), "{out:?}");
        assert!(
            t.elapsed() >= Duration::from_secs(6),
            "the run ended at {:?}, before the program finished",
            t.elapsed()
        );
        assert!(
            t.elapsed() < Duration::from_secs(12),
            "the run ended at {:?}, past the program's 7 s",
            t.elapsed()
        );
        until("the picture is stored", || {
            store.list().iter().any(|rec| rec.file == "a/done.png")
        })
        .await;
    }

    /// A `term` ask cannot finish this program: the fake segfaults on SIGTERM, as
    /// SatDump 1.2.2 did when an LRPT run was stopped mid-run (task 29's
    /// measurement). The run fails with the signal and stores nothing; the rows that
    /// need a finish ask SIGINT.
    #[tokio::test]
    async fn a_term_ask_crashes_the_fake_and_stores_nothing() {
        let rows = [finish_row(
            json!({"signal": "term", "grace_ms": 20000}),
            300,
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        next_event(&mut r.rx_out, 10).await.expect("the pid line");
        drop(r.tx);
        match result_within(r.handle, 10).await {
            Err(StageError::Failed(m)) => {
                assert!(
                    m.contains("signal") || m.contains("11"),
                    "the crash is not named: {m}"
                );
            }
            other => panic!("a SIGTERM crash did not fail the run: {other:?}"),
        }
        assert!(store.list().is_empty(), "{:?}", store.list());
    }

    /// The same program, its picture 7 s away, without a `finish` ask: killed at
    /// today's 5 s grace, the picture unwritten and the store empty, as today.
    #[tokio::test]
    async fn a_program_without_an_ask_is_killed_at_todays_grace() {
        let rows = [row_with_args(
            &["--out", "$out_dir", "--finish-ms", "7000"],
            Value::Null,
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        drop(r.tx);
        let t = std::time::Instant::now();
        let out = result_within(r.handle, 20).await;
        assert!(matches!(out, Ok(())), "{out:?}");
        assert!(
            t.elapsed() >= Duration::from_secs(4),
            "the run ended at {:?}, before today's grace",
            t.elapsed()
        );
        assert!(
            store.list().is_empty(),
            "stored the picture of a program that never wrote one"
        );
    }

    /// A program that needs 7 s of a 2 s grace: killed at its grace, and the job's
    /// context says so.
    #[tokio::test]
    async fn a_program_asked_to_finish_is_killed_at_its_short_grace() {
        let rows = [finish_row(json!({"signal": "int", "grace_ms": 2000}), 7000)];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        next_event(&mut r.rx_out, 10).await.expect("the pid line");
        drop(r.tx);
        let t = std::time::Instant::now();
        let out = result_within(r.handle, 20).await;
        assert!(matches!(out, Ok(())), "{out:?}");
        assert!(
            t.elapsed() < Duration::from_secs(4),
            "the run ended at {:?}, past the program's 2 s grace",
            t.elapsed()
        );
        assert_eq!(
            r.context.lock().unwrap()["external"]["finish"],
            "killed after 2 s",
            "the job's context"
        );
        assert!(
            store.list().is_empty(),
            "stored the picture of a killed program"
        );
    }

    /// A stopped run asks its program to finish: the run is `Cancelled` (a stop is a
    /// stop), and the program's own exit 0 is its clean end, so its picture is stored.
    #[tokio::test]
    async fn a_stopped_program_asked_to_finish_stores_its_picture() {
        let rows = [finish_row(json!({"signal": "int", "grace_ms": 20000}), 300)];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        next_event(&mut r.rx_out, 10).await.expect("the pid line");
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        until("the picture is stored", || {
            store.list().iter().any(|rec| rec.file == "a/done.png")
        })
        .await;
    }

    /// A stopped run whose program needs longer than the stop's own grace: the run
    /// ends within the stop bound, the program is killed, and the store is empty.
    #[tokio::test]
    async fn a_stopped_program_past_the_stop_grace_is_killed_within_the_bound() {
        let rows = [finish_row(
            json!({"signal": "int", "grace_ms": 20000}),
            10000,
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        let ev = next_event(&mut r.rx_out, 10).await.expect("the pid line");
        let pid = ev["n"].as_u64().expect("the pid");
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 5).await,
            Err(StageError::Cancelled)
        ));
        until("the program is gone", || !alive(pid)).await;
        assert!(
            store.list().is_empty(),
            "stored the picture of a killed program"
        );
    }

    /// A stop past an ask already sent does not send another: a program taking
    /// its time over the first ask is not hurried by a second, and the stop's
    /// wait ends at the deadline the ask set, the earlier bound.
    #[tokio::test]
    async fn a_stop_past_an_ask_already_sent_does_not_ask_again() {
        let rows = [row_with_args(
            &["--out", "$out_dir", "--finish-ms", "10000", "twice"],
            json!({"signal": "int", "grace_ms": 1000}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        let ev = next_event(&mut r.rx_out, 10).await.expect("the pid line");
        let pid = ev["n"].as_u64().expect("the pid");
        drop(r.tx);
        // The ask was sent with the input's close; the stop comes half the
        // ask's grace in.
        tokio::time::sleep(Duration::from_millis(500)).await;
        r.cancel.cancel();
        let t = std::time::Instant::now();
        assert!(
            matches!(result_within(r.handle, 5).await, Err(StageError::Cancelled)),
            "the run"
        );
        assert!(
            t.elapsed() >= Duration::from_millis(300),
            "the run ended at {:?}, before the ask's deadline",
            t.elapsed()
        );
        assert!(
            t.elapsed() < Duration::from_secs(2),
            "the run ended at {:?}, past the stop's bound",
            t.elapsed()
        );
        until("the program is gone", || !alive(pid)).await;
        assert!(
            store.list().is_empty(),
            "stored the picture a second ask finished"
        );
    }

    /// A stop past the program's own exit waits for the program's whole group,
    /// as an ended input's does: a child finishing the work the program led is
    /// part of the ask — its picture taken by the sweep — and the stop's wait
    /// for it holds past the program's exit, within the stop's own bound.
    #[tokio::test]
    async fn a_stop_past_the_programs_exit_waits_for_its_group() {
        let rows = [row_with_args(
            &[
                "--out",
                "$out_dir",
                "--finish-ms",
                "300",
                "--child-ms",
                "1200",
                "child",
            ],
            json!({"signal": "int", "grace_ms": 20000}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        next_event(&mut r.rx_out, 10).await.expect("the pid line");
        next_event(&mut r.rx_out, 10)
            .await
            .expect("the child's pid line");
        drop(r.tx);
        // The program exits on the ask at ~0.3 s; the stop comes past its
        // exit, its child still finishing the program's work.
        tokio::time::sleep(Duration::from_millis(600)).await;
        r.cancel.cancel();
        let t = std::time::Instant::now();
        assert!(
            matches!(result_within(r.handle, 5).await, Err(StageError::Cancelled)),
            "the run"
        );
        assert!(
            t.elapsed() >= Duration::from_millis(300),
            "the run ended at {:?}, before the program's group finished",
            t.elapsed()
        );
        assert!(
            t.elapsed() < Duration::from_secs(2),
            "the run ended at {:?}, past the stop's bound",
            t.elapsed()
        );
        until("the child's picture is stored", || {
            store.list().iter().any(|rec| rec.file == "a/child.png")
        })
        .await;
    }

    /// A program that finishes just past its grace — inside the second the old
    /// path took from the deadline to its kill — is killed at its deadline,
    /// before its picture is written, not after it: a program given up on is
    /// gone by its grace, not by the reaping a second later.
    #[tokio::test]
    async fn a_program_finishing_just_past_its_grace_is_killed_at_it() {
        let rows = [finish_row(json!({"signal": "int", "grace_ms": 2000}), 2600)];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        let ev = next_event(&mut r.rx_out, 10).await.expect("the pid line");
        let pid = ev["n"].as_u64().expect("the pid");
        drop(r.tx);
        let t = std::time::Instant::now();
        assert!(
            matches!(result_within(r.handle, 10).await, Ok(())),
            "the run"
        );
        assert!(
            t.elapsed() >= Duration::from_secs(2),
            "the run ended at {:?}, before the program's grace",
            t.elapsed()
        );
        until("the program is gone", || !alive(pid)).await;
        assert!(
            t.elapsed() < Duration::from_millis(2400),
            "the run ended at {:?}, past the deadline's kill",
            t.elapsed()
        );
        assert_eq!(
            r.context.lock().unwrap()["external"]["finish"],
            "killed after 2 s",
            "the job's context"
        );
        assert!(
            store.list().is_empty(),
            "stored the picture of a program killed at its grace"
        );
    }

    /// The same with a program that ignores its ask altogether: the run ends within
    /// the stop bound, and no process of the group is left.
    #[tokio::test]
    async fn a_stopped_program_ignoring_its_ask_is_killed_within_the_bound() {
        let rows = [finish_row_ignoring(
            json!({"signal": "int", "grace_ms": 20000}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        let ev = next_event(&mut r.rx_out, 10).await.expect("the pid line");
        let pid = ev["n"].as_u64().expect("the pid");
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 5).await,
            Err(StageError::Cancelled)
        ));
        until("the program is gone", || !alive(pid)).await;
        assert!(
            store.list().is_empty(),
            "stored the picture of a killed program"
        );
    }

    /// A child of the program's own, holding the output directory open: the signal
    /// reaches both (the child writes its own picture), and no process of the group is
    /// left after the stop.
    #[tokio::test]
    async fn a_child_of_the_program_is_reached_by_the_ask_too() {
        let rows = [finish_row_with_child(
            json!({"signal": "int", "grace_ms": 20000}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        let first = next_event(&mut r.rx_out, 10).await.expect("a pid line");
        let second = next_event(&mut r.rx_out, 10)
            .await
            .expect("the other pid line");
        let pids = (
            first["n"].as_u64().expect("the pid"),
            second["n"].as_u64().expect("the pid"),
        );
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        until("the parent is gone", || !alive(pids.0)).await;
        until("the child is gone", || !alive(pids.1)).await;
        until("both pictures are stored", || {
            store
                .list()
                .iter()
                .filter(|rec| rec.file == "a/done.png" || rec.file == "a/child.png")
                .count()
                == 2
        })
        .await;
    }

    /// A program that finishes only when asked never reads its input: a write into
    /// its full stdin pipe blocks, and an input that ends behind the blocked write —
    /// its end told at once, from the write itself — still ends, its ask still
    /// sent, so the program finishes and its picture is stored. The ask waits on the
    /// input's own end, not the write's, and what the run ends holding unread — the
    /// frames behind the blocked write — is the input's loss, counted with the rest.
    #[tokio::test]
    async fn an_input_ending_behind_a_blocked_write_still_sends_its_ask() {
        let rows = [finish_row(json!({"signal": "int", "grace_ms": 20000}), 300)];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        // 30 frames fit the leader's 64 KiB pipe with room to spare, and the sleep
        // gives the feed its slice to drain them: whole, none lost.
        send(&r.tx, 30, 480, 48_000);
        next_event(&mut r.rx_out, 10).await.expect("the pid line");
        tokio::time::sleep(Duration::from_millis(200)).await;
        // The next 70 reach a drained pipe with room for 4 frames alone: the feed's
        // write of the fifth blocks there, the frames behind it held unread while
        // the input closes behind them.
        send(&r.tx, 70, 480, 48_000);
        drop(r.tx);
        let t = std::time::Instant::now();
        let out = result_within(r.handle, 10).await;
        assert!(matches!(out, Ok(())), "the run: {out:?}");
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "the run ended at {:?}, past the ask's whole grace",
            t.elapsed()
        );
        // The frames the feed had yet to read when the run ended — the 65 of the
        // 70 behind the blocked write — never reached the program, so they are
        // the input's loss, not its silence.
        let skipped = r.context.lock().unwrap()["input"]["skipped_frames"]
            .as_u64()
            .expect("the frames left unread are counted");
        assert!(
            skipped >= 20,
            "counted {skipped} unread: {:?}",
            r.context.lock().unwrap()
        );
        until("the picture is stored", || {
            store.list().iter().any(|rec| rec.file == "a/done.png")
        })
        .await;
    }

    /// A program asked to finish may leave a child behind that still holds its
    /// output open and finishes its work after the program's own exit: the run waits
    /// for the whole process group, so the child's work lands with the program's. The
    /// child takes 2 s where the program takes 300 ms, once signalled.
    #[tokio::test]
    async fn a_child_finishing_its_programs_work_is_waited_for_past_its_exit() {
        let rows = [row_with_args(
            &[
                "--out",
                "$out_dir",
                "--finish-ms",
                "300",
                "--child-ms",
                "2000",
                "child",
            ],
            json!({"signal": "int", "grace_ms": 20000}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        let first = next_event(&mut r.rx_out, 10).await.expect("a pid line");
        let second = next_event(&mut r.rx_out, 10)
            .await
            .expect("the other pid line");
        let pids = (
            first["n"].as_u64().expect("the pid"),
            second["n"].as_u64().expect("the pid"),
        );
        drop(r.tx);
        let t = std::time::Instant::now();
        let out = result_within(r.handle, 20).await;
        assert!(matches!(out, Ok(())), "the run: {out:?}");
        assert!(
            t.elapsed() >= Duration::from_millis(2000),
            "the run ended at {:?}, before the child had finished",
            t.elapsed()
        );
        until("the parent is gone", || !alive(pids.0)).await;
        until("the child is gone", || !alive(pids.1)).await;
        until("both pictures are stored", || {
            store
                .list()
                .iter()
                .filter(|rec| rec.file == "a/done.png" || rec.file == "a/child.png")
                .count()
                == 2
        })
        .await;
    }

    /// The run is stopped before its output connected — one that waits on the port its
    /// program never opens — and its program is still asked to finish (a stop asks, as
    /// the pump's own stop does): the run ends cancelled, its picture stored, not swept
    /// away by a reaping that never asked.
    #[tokio::test]
    async fn a_stop_before_the_output_connected_asks_its_program_to_finish() {
        let mut rows = [row_with_args(
            &["--out", "$out_dir", "--finish-ms", "300"],
            json!({"signal": "int", "grace_ms": 20000}),
        )];
        // The output connects over TCP, a port the program never opens: the run waits
        // on its connect, and the stop catches it there.
        rows[0]["decoder"]["output"] = json!({
            "via": "tcp", "port": "$port", "parser": "json_lines"
        });
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        // The program's handlers are in place once it has started: the output port it
        // never opens gives nothing to wait on, so it is given a start's own time
        // before the stop, still well within the run's 5 s connect window.
        tokio::time::sleep(Duration::from_millis(600)).await;
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        until("the picture is stored", || {
            store.list().iter().any(|rec| rec.file == "a/done.png")
        })
        .await;
    }

    /// The same stop, before the output connected, asks a program whose group holds
    /// more than its leader — the `child` mode's child, finishing the program's work
    /// long after the leader has exited. The ask waited the leader alone and
    /// returned with the group mid-work: the reaping that followed killed the child
    /// between its writes, and the sweep took the leader's picture as finished work.
    /// The ask now waits the whole group to the stop's own bound, so a group still
    /// holding on past it is killed — and nothing it leaves half-done is taken.
    #[tokio::test]
    async fn a_stop_before_the_output_connected_asks_the_whole_group_to_finish() {
        let mut rows = [row_with_args(
            &[
                "--out",
                "$out_dir",
                "--finish-ms",
                "300",
                "--child-ms",
                "5000",
                "child",
            ],
            json!({"signal": "int", "grace_ms": 20000}),
        )];
        // The output connects over TCP, a port the program never opens: the run waits
        // on its connect, and the stop catches it there.
        rows[0]["decoder"]["output"] = json!({
            "via": "tcp", "port": "$port", "parser": "json_lines"
        });
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        // The program's handlers are in place once it has started: the output port it
        // never opens gives nothing to wait on, so it is given a start's own time
        // before the stop, still well within the run's 5 s connect window.
        tokio::time::sleep(Duration::from_millis(600)).await;
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        assert!(
            store.list().is_empty(),
            "stored what a group asked mid-work left: {:?}",
            store.list()
        );
    }

    /// A program without an ask of its own — its row's `finish` block is `Null` — is
    /// not killed at the deadline its ended input gives it but left for the run's own
    /// reaping, as it has always been: a line it prints just past the deadline, within
    /// the second the arm's drain takes, is still published, and the picture it writes
    /// beside it is taken by the sweep. A kill in the arm would drop both.
    #[tokio::test]
    async fn a_program_without_an_ask_is_left_to_the_reaping_past_its_deadline() {
        let rows = [row_with_args(
            &["--out", "$out_dir", "--finish-ms", "5400", "eof"],
            Value::Null,
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        next_event(&mut r.rx_out, 10).await.expect("the pid line");
        send(&r.tx, 1, 480, 48_000);
        drop(r.tx);
        let t = std::time::Instant::now();
        let out = result_within(r.handle, 20).await;
        assert!(matches!(out, Ok(())), "the run: {out:?}");
        assert!(
            t.elapsed() >= Duration::from_secs(5),
            "the run ended at {:?}, before the input's grace",
            t.elapsed()
        );
        assert!(
            t.elapsed() < Duration::from_secs(8),
            "the run ended at {:?}, past the input's grace",
            t.elapsed()
        );
        let late = next_event(&mut r.rx_out, 10)
            .await
            .expect("the line printed past the deadline");
        assert_eq!(late["text"], "late", "the late line: {late}");
        until("the picture is stored", || {
            store.list().iter().any(|rec| rec.file == "a/done.png")
        })
        .await;
    }

    /// A program flooding its stdout takes the run's output arm for itself: the arm
    /// that reads the line in hand is always ready, so the run's own ends — the
    /// deadline among them — are polled ahead of the output, and a flooded run still
    /// ends at its deadline, killed, storing nothing.
    #[tokio::test]
    async fn a_program_flooding_its_output_ends_at_its_deadline() {
        let rows = [row_with_args(
            &["--out", "$out_dir", "flood"],
            json!({"signal": "int", "grace_ms": 2000}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        // The flood swamps a slow reader — the read may even find the ring
        // already moved past its first lines — so the first line read may be
        // any line, not the pid line; any line still says the fake's signals
        // are set and its flood has begun.
        loop {
            match r.rx_out.recv().await {
                Ok(_) => break,
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => panic!("the bus closed"),
            }
        }
        send(&r.tx, 1, 480, 48_000);
        drop(r.tx);
        let t = std::time::Instant::now();
        let out = result_within(r.handle, 6).await;
        assert!(matches!(out, Ok(())), "the run: {out:?}");
        assert!(
            t.elapsed() >= Duration::from_secs(2),
            "the run ended at {:?}, before the ask's grace",
            t.elapsed()
        );
        assert!(
            t.elapsed() < Duration::from_secs(4),
            "the run ended at {:?}, past the ask's grace",
            t.elapsed()
        );
        assert_eq!(
            r.context.lock().unwrap()["external"]["finish"],
            "killed after 2 s",
            "the job's context"
        );
        assert!(
            store.list().is_empty(),
            "stored the picture of a killed program"
        );
    }

    /// An ask's deadline may fall on a group whose leader has already exited 0 — its
    /// child still finishing its work — and the kill then lands between the child's
    /// writes, leaving its picture half-written. The leader's own exit status is not
    /// the group's, so nothing is taken: not the half-written picture, and not the
    /// whole one the leader left before it died.
    #[tokio::test]
    async fn a_group_killed_between_its_childs_writes_stores_nothing() {
        let rows = [row_with_args(
            &[
                "--out",
                "$out_dir",
                "--finish-ms",
                "300",
                "--child-ms",
                "100",
                "--chunk-ms",
                "500",
                "child",
            ],
            json!({"signal": "int", "grace_ms": 2000}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        let _ = next_event(&mut r.rx_out, 10).await.expect("a pid line");
        let _ = next_event(&mut r.rx_out, 10)
            .await
            .expect("the other pid line");
        drop(r.tx);
        let t = std::time::Instant::now();
        let out = result_within(r.handle, 10).await;
        assert!(matches!(out, Ok(())), "the run: {out:?}");
        assert!(
            t.elapsed() >= Duration::from_secs(2) && t.elapsed() < Duration::from_secs(4),
            "the run ended at {:?}, not at its ask's deadline",
            t.elapsed()
        );
        assert_eq!(
            r.context.lock().unwrap()["external"]["finish"],
            "killed after 2 s",
            "the job's context"
        );
        assert!(
            store.list().is_empty(),
            "stored what a killed group left half-written: {:?}",
            store.list()
        );
    }

    /// A stop that finds the ask's deadline already past — the run held away from
    /// its pump while the deadline went by — kills the program at once: the
    /// deadline gave up on the program already, so the stop owes it no second
    /// grace beside the first. What it leaves unfinished is not taken.
    #[tokio::test]
    async fn a_stopped_run_past_its_asks_deadline_is_killed_at_once() {
        let rows = [finish_row(json!({"signal": "int", "grace_ms": 2000}), 2500)];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        send(&r.tx, 1, 480, 48_000);
        let _ = next_event(&mut r.rx_out, 10).await.expect("the pid line");
        // The input ends, so the row's ask goes out: the program is signalled,
        // given 2 s by the row, its own finish to take 2.5.
        drop(r.tx);
        // The test holds the runtime's one worker from just before the deadline,
        // so the pump is not there to meet it, and the deadline goes by unpolled...
        tokio::time::sleep(Duration::from_millis(1950)).await;
        let spin = std::time::Instant::now();
        while spin.elapsed() < Duration::from_millis(200) {}
        // ...and the stop, come after it, finds the run past its deadline.
        r.cancel.cancel();
        let t = std::time::Instant::now();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        assert!(
            t.elapsed() < Duration::from_secs(1),
            "the run ended at {:?}, on a stop past its deadline owing no wait",
            t.elapsed()
        );
        assert!(
            store.list().is_empty(),
            "stored what a program killed at its passed deadline left: {:?}",
            store.list()
        );
    }

    /// A program may close its input while it goes on running — a muxer done with
    /// its stdin — and the feed's next write into the closed pipe fails. Such a run
    /// never learns of a close behind a blocked write, whose notice the failed feed
    /// drops unsend: the wait on it holds, and the run's own ends — a stop among
    /// them — carry it. Asking the answer the notice's receiver already gave is a
    /// panic, not a wait.
    #[tokio::test]
    async fn a_program_closing_its_input_while_it_runs_is_still_asked_to_finish() {
        let rows = [row_with_args(
            &["--out", "$out_dir", "--finish-ms", "300", "close0"],
            json!({"signal": "int", "grace_ms": 20000}),
        )];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        // The pid line comes after the close, so the pipes to the program are
        // already broken by the time the run feeds it: the feed's write of the
        // one frame fails, and its notice of the close is never sent.
        next_event(&mut r.rx_out, 10).await.expect("the pid line");
        send(&r.tx, 1, 480, 48_000);
        // A poll past the failed write before the stop: the run's ask waits on
        // the input's own end, and the poll that asks it nothing must not ask
        // again of the end the failed feed left behind.
        tokio::time::sleep(Duration::from_millis(100)).await;
        // The program runs on past the failed write, so only the run's own ends
        // can carry it: stopped, it is asked to finish, takes its 300 ms, and
        // its group ends within the stop's bound.
        r.cancel.cancel();
        let t = std::time::Instant::now();
        let out = result_within(r.handle, 30).await;
        assert!(
            matches!(out, Err(StageError::Cancelled)),
            "the run: {out:?}"
        );
        assert!(
            t.elapsed() >= Duration::from_millis(300),
            "the run ended at {:?}, before the program finished asked",
            t.elapsed()
        );
        until("the picture is stored", || {
            store.list().iter().any(|rec| rec.file == "a/done.png")
        })
        .await;
    }

    /// A run without an ask is stopped exactly as it always was: its program
    /// killed, its input dropped where it stood. What such a run ends holding
    /// unread is its own ending, not the input's loss — the program never
    /// promised to read it — so none of it is counted.
    #[tokio::test]
    async fn a_stopped_run_without_an_ask_counts_no_lost_input() {
        let rows = [row_with_args(&["--out", "$out_dir"], Value::Null)];
        let dir = tempfile::tempdir().unwrap();
        let store = arf_store(dir.path());
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start_finish(stage, "fake_finish", store.clone());
        next_event(&mut r.rx_out, 10).await.expect("the pid line");
        // More than the program's pipe holds, sent to a program that reads
        // nothing: the run ends with frames in hand the program never took.
        send(&r.tx, 40, 480, 48_000);
        tokio::time::sleep(Duration::from_millis(200)).await;
        r.cancel.cancel();
        let out = result_within(r.handle, 10).await;
        assert!(
            matches!(out, Err(StageError::Cancelled)),
            "the run: {out:?}"
        );
        assert!(
            r.context.lock().unwrap()["input"]["skipped_frames"].is_null(),
            "a run without an ask counted its own ending's unread: {:?}",
            r.context.lock().unwrap()
        );
    }
}

/// A program row's status, polled over HTTP while it runs (see `decoder.status`): the
/// tests below run `fake_status`, which serves the bodies Task 27 saved from SatDump
/// 1.2.2 in the order its arguments give, on the port zeta picks (`$status_port`).
mod status {
    use super::*;

    /// A program row `id` running `fake_status`, its `decoder.status` block polling
    /// `fields` (its event fields `events`) every 500 ms, asking the fake for `order`'s
    /// bodies (each request takes the next, the last repeating). Its ports come from
    /// `1024` up to [`ROW_PORT_MAX`], the row's `port_max`.
    fn status_row(
        id: &str,
        order: &[&str],
        fields: Value,
        events: Value,
        schema: Value,
        summary: &str,
    ) -> Value {
        let mut args = vec!["--http_server", "127.0.0.1:$status_port"];
        args.extend(order);
        let mut r = row(
            id,
            &fake("fake_status"),
            &args,
            "cs16",
            48_000,
            "stdin",
            "stdout",
            "json_lines",
            summary,
            schema,
        );
        r["decoder"]["port_max"] = json!(ROW_PORT_MAX);
        r["decoder"]["status"] = json!({
            "via": "http",
            "port": "$status_port",
            "path": "/api",
            "interval_ms": 500,
            "fields": fields,
            "events": events
        });
        r
    }

    /// The `port_max` every status row names: its run picks the ports it hands out
    /// from `1024` up to this, below the ephemeral range.
    const ROW_PORT_MAX: u16 = 2048;

    /// The status fields the two Meteor pipelines need (decision 23): the list form
    /// reads one field from whichever module the pipeline reports it under.
    fn meteor_fields() -> Value {
        json!({
            "lock": [
                "/ccsds_conv_concat_decoder/deframer_lock",
                "/meteor_lrpt_decoder/deframer_lock"
            ],
            "ber": [
                "/ccsds_conv_concat_decoder/viterbi_ber",
                "/meteor_lrpt_decoder/viterbi_ber"
            ],
            "snr_db": "/psk_demod/snr",
            "peak_snr_db": "/psk_demod/peak_snr",
            "freq": "/psk_demod/freq"
        })
    }

    /// The event schema of a row polling the Meteor fields.
    fn meteor_schema() -> Value {
        json!({
            "lock": {"type": "boolean"},
            "ber": {"type": "number"},
            "snr_db": {"type": "number"},
            "peak_snr_db": {"type": "number"},
            "freq": {"type": "number"}
        })
    }

    /// `v` is `n` within a rounding step: a 17-digit decimal in a JSON body and the
    /// same digits in the test can be one unit in the last place apart, as the two are
    /// parsed by different readers.
    fn assert_near(v: Option<f64>, n: f64, at: &str) {
        let v = v.unwrap_or_else(|| panic!("not a number: {at}"));
        assert!((v - n).abs() < 1e-9, "{v} is not {n}: {at}");
    }

    /// One run of a status row: like [`start`], with a [`Running`] whose event output
    /// the poll's events reach.
    fn start_status(rows: &[Value]) -> Running {
        let stage = ExternalDecodeStage::new(Arc::new(registry(rows)));
        let id = rows[0]["id"].as_str().unwrap().to_string();
        start(stage, &id)
    }

    /// The job's `external.status` context, as the poll noted it.
    fn status_context(r: &Running) -> Value {
        r.context.lock().unwrap()["external"]["status"].clone()
    }

    /// The 72k bodies, no lock then locked: two events (`lock` false, then `lock`
    /// true), the first value counting as a change (decision 24).
    #[tokio::test]
    async fn the_72k_bodies_no_lock_then_locked_make_two_events() {
        let rows = [status_row(
            "fake_status",
            &["no-lock", "locked"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        )];
        let mut r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        let first = next_event(&mut r.rx_out, 5).await.expect("a first event");
        assert_eq!(first["protocol"], "fake_status", "{first}");
        assert_eq!(first["handler"], "fake_status", "{first}");
        assert_eq!(first["lock"], false, "{first}");
        assert_eq!(first["ber"], 0.306396484375, "{first}");
        assert_near(first["snr_db"].as_f64(), 24.313066482543945, "{first}");
        assert_near(first["peak_snr_db"].as_f64(), 24.72117042541504, "{first}");
        assert_near(first["freq"].as_f64(), 0.6629500389099121, "{first}");
        assert!(
            first["summary"].as_str().unwrap().contains("false"),
            "{first}"
        );
        let second = next_event(&mut r.rx_out, 5).await.expect("a second event");
        assert_eq!(second["lock"], true, "{second}");
        assert_eq!(second["ber"], 0.009765625, "{second}");
        assert_near(second["snr_db"].as_f64(), 24.160188674926758, "{second}");
        assert_near(second["freq"].as_f64(), -1.1670303344726563, "{second}");
        // The steady body makes no third event.
        assert!(
            next_event(&mut r.rx_out, 2).await.is_none(),
            "a steady value makes no event"
        );
        r.cancel.cancel();
        let cx = status_context(&r);
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        assert_eq!(cx["lock"], true, "{cx}");
        assert!(cx["at"].is_u64(), "the last poll's time: {cx}");
        assert!(cx.get("unmatched").is_none(), "a failure note: {cx}");
    }

    /// The 80k body through the same block: the second pointer is read (decision 23),
    /// `lock` is false and `ber` the 80k value.
    #[tokio::test]
    async fn the_80k_body_is_read_through_the_second_pointer() {
        let rows = [status_row(
            "fake_status",
            &["80k"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        )];
        let mut r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        let ev = next_event(&mut r.rx_out, 5).await.expect("an event");
        assert_eq!(ev["lock"], false, "{ev}");
        assert_eq!(ev["ber"], 0.538330078125, "{ev}");
        assert_eq!(ev["snr_db"], 0.0, "{ev}");
        assert_near(ev["freq"].as_f64(), 140.613525390625, "{ev}");
        r.cancel.cancel();
        let cx = status_context(&r);
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        assert_eq!(cx["lock"], false, "{cx}");
        assert!(cx.get("unmatched").is_none(), "{cx}");
    }

    /// A row whose fake goes on serving past the end of its input: the run ends
    /// its input, gives the fake its exit grace, then kills it at its deadline.
    /// The status poll stops with the kill — before the drain, the reaping and
    /// the sweep the ending runs through — so a run that ends clean notes no
    /// failure against the port of a program already dead.
    #[tokio::test]
    async fn a_program_killed_at_its_deadline_notes_no_status_failure() {
        let mut row = status_row(
            "fake_status",
            &["no-lock"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        );
        row["decoder"]["args"] = json!([
            "--http_server",
            "127.0.0.1:$status_port",
            "--ignore-eof",
            "no-lock"
        ]);
        let rows = [row];
        let mut r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        let first = next_event(&mut r.rx_out, 5).await.expect("a first event");
        assert_eq!(first["lock"], false, "{first}");
        drop(r.tx);
        assert!(
            matches!(result_within(r.handle, 30).await, Ok(())),
            "the run ended as its runner reads it"
        );
        let cx = r.context.lock().unwrap()["external"]["status"].clone();
        assert!(
            cx.get("failed").is_none(),
            "noted a failure of a program killed at its deadline: {cx}"
        );
    }

    /// The wrong-type body: `freq` maps to null, nothing is noted as a failure, and
    /// `lock` reads false although the body's `viterbi_lock` is 1.
    #[tokio::test]
    async fn the_wrong_type_body_maps_freq_to_null() {
        let rows = [status_row(
            "fake_status",
            &["wrong-type"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        )];
        let mut r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        let ev = next_event(&mut r.rx_out, 5).await.expect("an event");
        assert_eq!(ev["lock"], false, "{ev}");
        assert_eq!(ev["freq"], Value::Null, "{ev}");
        assert_eq!(ev["ber"], 0.999755859375, "{ev}");
        r.cancel.cancel();
        let cx = status_context(&r);
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        assert_eq!(cx["freq"], Value::Null, "{cx}");
        assert!(
            cx.get("unmatched").is_none() && cx.get("failed").is_none(),
            "nothing is noted as a failure: {cx}"
        );
    }

    /// `"freq": null` at the mapped pointer is a match with a `null` value: a pointer
    /// that resolves is not an unmatched one, and a body that answers only in nulls
    /// is a body that answered.
    #[tokio::test]
    async fn a_null_at_the_mapped_pointer_is_matched() {
        let rows = [status_row(
            "fake_status",
            &["wrong-type"],
            json!({"freq": "/psk_demod/freq"}),
            json!([]),
            meteor_schema(),
            "{freq}",
        )];
        let mut r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        until("the polled field is read", || {
            status_context(&r).get("freq").is_some()
        })
        .await;
        let cx = status_context(&r);
        assert_eq!(cx["freq"], Value::Null, "{cx}");
        assert!(cx.get("unmatched").is_none(), "noted unmatched: {cx}");
        assert!(cx.get("failed").is_none(), "noted a failure: {cx}");
        assert!(
            next_event(&mut r.rx_out, 1).await.is_none(),
            "no field is named as an event"
        );
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
    }

    /// The APT body through a block that maps only `unsynced_lines` and names no
    /// event: the context shows the number, and no event is made.
    #[tokio::test]
    async fn the_apt_body_names_no_event() {
        let rows = [status_row(
            "fake_apt_status",
            &["apt"],
            json!({"unsynced_lines": "/noaa_apt_decoder/unsynced_lines"}),
            json!([]),
            json!({"unsynced_lines": {"type": "integer"}}),
            "{unsynced_lines}",
        )];
        let mut r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        until("the unsynced lines are noted", || {
            status_context(&r)["unsynced_lines"] == json!(52)
        })
        .await;
        assert!(
            next_event(&mut r.rx_out, 2).await.is_none(),
            "no event is made"
        );
        r.cancel.cancel();
        let cx = status_context(&r);
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        assert_eq!(cx["unsynced_lines"], 52, "{cx}");
        assert!(cx.get("unmatched").is_none(), "{cx}");
    }

    /// The APT body through the Meteor block: `external.status.unmatched` is noted
    /// once, and polling goes on.
    #[tokio::test]
    async fn the_apt_body_through_the_meteor_block_is_noted_unmatched() {
        let rows = [status_row(
            "fake_status",
            &["apt"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        )];
        let mut r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        until("the unmatched note", || {
            status_context(&r)["unmatched"] == json!(true)
        })
        .await;
        assert!(next_event(&mut r.rx_out, 1).await.is_none());
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
    }

    /// Set in the re-run of this test whose process carries the proxy environment.
    const PROXY_CHILD: &str = "ZETA_EXTERNAL_PROXY_CHILD";

    /// A proxy the environment names does not take the loopback poll: the client asks
    /// the port it was pointed at, not the proxy (`HTTP_PROXY` here names a dead one).
    #[tokio::test]
    async fn a_proxy_environment_does_not_take_the_loopback_poll() {
        // The proxy is put in this test's own environment by re-running it in a
        // child process that carries it (no `set_var` in a threaded test binary).
        // `NO_PROXY` is left out of the child: naming the loopback there would
        // exempt the poll from the proxy, and with it set the test would pass
        // without the fix.
        if std::env::var_os(PROXY_CHILD).is_none() {
            let exe = std::env::current_exe().unwrap();
            let mut cmd = std::process::Command::new(exe);
            cmd.args([
                "--exact",
                "status::a_proxy_environment_does_not_take_the_loopback_poll",
                "--test-threads=1",
                "--nocapture",
            ])
            .env(PROXY_CHILD, "1")
            .env_remove("NO_PROXY")
            .env_remove("no_proxy");
            for k in ["HTTP_PROXY", "http_proxy"] {
                cmd.env(k, "http://127.0.0.1:9");
            }
            let out = cmd.output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success(),
                "{text}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(text.contains("1 passed"), "{text}");
            return;
        }
        assert_eq!(
            std::env::var("HTTP_PROXY").as_deref(),
            Ok("http://127.0.0.1:9"),
            "the child re-run carries the proxy"
        );
        let rows = [status_row(
            "fake_status",
            &["no-lock"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        )];
        let mut r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        let first = next_event(&mut r.rx_out, 5)
            .await
            .expect("the poll reached the fake");
        assert_eq!(first["lock"], false, "{first}");
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
    }

    /// A 500 answer is noted once.
    #[tokio::test]
    async fn a_500_answer_is_noted_once() {
        let rows = [status_row(
            "fake_status",
            &["http500"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        )];
        let mut r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        until("the poll's failure is noted", || {
            status_context(&r)["failed"]["http_500"] == json!(true)
        })
        .await;
        assert!(next_event(&mut r.rx_out, 1).await.is_none());
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        // One note, however many polls failed: only the first is the note.
        let notes = r.notes.lock().unwrap().clone();
        assert_eq!(
            notes
                .iter()
                .filter(|n| !n["external"]["status"]["failed"]["http_500"].is_null())
                .count(),
            1,
            "noted once: {notes:?}"
        );
    }

    /// A 404 answer is noted: the poll asks for the path its row named, and a
    /// program answering anything else there is a wrong turn it takes once.
    #[tokio::test]
    async fn a_404_answer_for_a_wrong_path_is_noted_once() {
        let mut row = status_row(
            "fake_status",
            &["no-lock"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        );
        row["decoder"]["status"]["path"] = json!("/nope");
        let rows = [row];
        let mut r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        until("the poll's failure is noted", || {
            status_context(&r)["failed"]["http_404"] == json!(true)
        })
        .await;
        let cx = status_context(&r);
        assert!(cx.get("lock").is_none(), "no body answered: {cx}");
        assert!(next_event(&mut r.rx_out, 1).await.is_none());
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        // One note, however many polls were answered 404.
        let notes = r.notes.lock().unwrap().clone();
        assert_eq!(
            notes
                .iter()
                .filter(|n| !n["external"]["status"]["failed"]["http_404"].is_null())
                .count(),
            1,
            "noted once: {notes:?}"
        );
    }

    /// A poll that fails one way and then another leaves both kinds noted: a timeout
    /// followed by a 500 keeps the timeout's note beside the 500's, each noted once.
    #[tokio::test]
    async fn failures_of_different_kinds_add_up() {
        let rows = [status_row(
            "fake_status",
            &["hold", "http500", "hold"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        )];
        let r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        until("the 500 is noted", || {
            status_context(&r)["failed"]["http_500"] == json!(true)
        })
        .await;
        let cx = status_context(&r);
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        assert_eq!(
            cx["failed"],
            json!({"http_500": true, "timeout": true}),
            "both kinds stay noted"
        );
        // One note per kind, however many polls failed.
        let notes = r.notes.lock().unwrap().clone();
        assert_eq!(
            notes
                .iter()
                .filter(|n| !n["external"]["status"]["failed"].is_null())
                .count(),
            2,
            "each kind noted once: {notes:?}"
        );
    }

    /// A server that never binds leaves the job running.
    #[tokio::test]
    async fn a_server_that_never_binds_leaves_the_job_running() {
        let rows = [status_row(
            "fake_status",
            &["nobind"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        )];
        let r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        until("the refused poll is noted", || {
            status_context(&r)["failed"]["refused"] == json!(true)
        })
        .await;
        assert!(!r.handle.is_finished(), "the job ended by itself");
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
    }

    /// A refused poll that is then answered clears the failure: SatDump starts a
    /// second or more after its launcher staged the plugins, and it loads its own
    /// plugins before it opens its port, so the first polls are refused. Once a poll
    /// answers, `external.status.failed` reads null (with the time it recovered), so
    /// a refused-then-good run does not stay marked as a failure. A run that never
    /// answers keeps its failure.
    #[tokio::test]
    async fn a_refused_poll_that_then_answers_clears_the_failure() {
        let mut row = status_row(
            "fake_status",
            &["no-lock"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        );
        // The program binds its port after two seconds: the first polls are refused.
        row["decoder"]["args"]
            .as_array_mut()
            .unwrap()
            .extend(["--bind-after".into(), "2000".into()]);
        let rows = [row];
        let mut r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        until("the refused poll is noted", || {
            status_context(&r)["failed"]["refused"] == json!(true)
        })
        .await;
        let first = next_event(&mut r.rx_out, 10)
            .await
            .expect("the first good answer's event");
        assert_eq!(first["lock"], false, "{first}");
        let cx = status_context(&r);
        assert_eq!(cx["failed"], Value::Null, "the failure stayed: {cx}");
        assert!(cx["recovered_at"].is_u64(), "no recovery time: {cx}");
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
    }

    /// A server that accepts the connection and never answers: the poll times out in
    /// 2 s, is noted once, the job runs on, and a stop ends within the stop bound.
    #[tokio::test]
    async fn a_server_that_accepts_and_never_answers_times_out() {
        let rows = [status_row(
            "fake_status",
            &["hold"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        )];
        let r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        let started = std::time::Instant::now();
        until("the poll timeout is noted", || {
            status_context(&r)["failed"]["timeout"] == json!(true)
        })
        .await;
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_secs(2),
            "the poll gave up before its 2 s bound: {waited:?}"
        );
        assert!(!r.handle.is_finished(), "the job ended by itself");
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        // One note, however many polls timed out.
        let notes = r.notes.lock().unwrap().clone();
        assert_eq!(
            notes
                .iter()
                .filter(|n| !n["external"]["status"]["failed"]["timeout"].is_null())
                .count(),
            1,
            "noted once: {notes:?}"
        );
    }

    /// A body that is not JSON is noted once, and the job runs on.
    #[tokio::test]
    async fn a_body_that_is_not_json_is_noted_once() {
        let rows = [status_row(
            "fake_status",
            &["notjson"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        )];
        let mut r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        until("the unparsable body is noted", || {
            status_context(&r)["failed"]["not_json"] == json!(true)
        })
        .await;
        assert!(next_event(&mut r.rx_out, 1).await.is_none());
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
    }

    /// A 1 MB body is cut off and noted.
    #[tokio::test]
    async fn a_1mb_body_is_cut_off_and_noted() {
        let rows = [status_row(
            "fake_status",
            &["big"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        )];
        let mut r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        until("the oversized body is noted", || {
            status_context(&r)["failed"]["too_long"] == json!(true)
        })
        .await;
        assert!(next_event(&mut r.rx_out, 1).await.is_none());
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
    }

    /// A body read error must discard the response: no partial bytes are parsed, and
    /// the failure kind is noted. The server here advertises a longer Content-Length
    /// than it sends: the whole JSON object arrives, then the connection closes before
    /// the message completes.
    #[tokio::test]
    async fn a_body_read_error_discards_the_response() {
        let rows = [status_row(
            "fake_status",
            &["overlong"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        )];
        let mut r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        until("the read error is noted", || {
            status_context(&r)["failed"]["error"] == json!(true)
        })
        .await;
        // The complete object that arrived before the error is not parsed: no event,
        // no fields in the context.
        assert!(
            next_event(&mut r.rx_out, 1).await.is_none(),
            "a body read error is not a poll"
        );
        assert!(status_context(&r).get("lock").is_none(), "no fields");
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
    }

    /// A chunked response missing its final chunk is a body read error: the response
    /// is discarded, the failure kind noted, and no partial body parsed.
    #[tokio::test]
    async fn a_chunked_response_missing_its_final_chunk_is_discarded() {
        let rows = [status_row(
            "fake_status",
            &["unchunked"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        )];
        let mut r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        until("the read error is noted", || {
            status_context(&r)["failed"]["error"] == json!(true)
        })
        .await;
        assert!(
            next_event(&mut r.rx_out, 1).await.is_none(),
            "a body read error is not a poll"
        );
        assert!(status_context(&r).get("lock").is_none(), "no fields");
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
    }

    /// A program that finishes, exits cleanly, and goes away: no poll after its exit
    /// may note the port it left behind as a failure. The row's packet output is a
    /// TCP port the program never opens, so the run reads it for a second after the
    /// exit — past the next poll — before it ends.
    #[tokio::test]
    async fn a_clean_exit_notes_no_failed_poll() {
        let mut row = status_row(
            "fake_status",
            &["no-lock"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        );
        row["decoder"]["args"] = json!([
            "--http_server",
            "127.0.0.1:$status_port",
            "--pcap-port",
            "$packet_port",
            "no-lock"
        ]);
        row["decoder"]["packets"] = json!({"via": "tcp", "port": "$packet_port", "parser": "pcap"});
        let stage = ExternalDecodeStage::new(Arc::new(registry(&[row])));
        let r = start_with(stage, "fake_status", true);
        send(&r.tx, 1, 480, 48_000);
        // The first poll is answered while the program runs.
        until("the first poll is answered", || {
            status_context(&r)["lock"] == json!(false)
        })
        .await;
        // The feed closes, the program finishes and exits 0: a clean end.
        drop(r.tx);
        let ended = result_within(r.handle, 10).await;
        assert!(matches!(ended, Ok(())), "the run ended by itself");
        let cx = r.context.lock().unwrap()["external"]["status"].clone();
        assert!(cx.get("failed").is_none(), "a noted failure: {cx}");
        assert_eq!(cx["lock"], false, "{cx}");
    }

    /// The port the run hands the program for `$status_port` comes from `1024` up
    /// to the row's `port_max`: the run never names a port the row's own bound
    /// excludes.
    #[tokio::test]
    async fn the_port_stays_within_the_row_s_port_max() {
        let path = std::env::temp_dir().join("zeta-ext-status-port.txt");
        let _ = std::fs::remove_file(&path);
        let mut row = status_row(
            "fake_status",
            &["no-lock"],
            meteor_fields(),
            json!(["lock"]),
            meteor_schema(),
            "{lock}",
        );
        row["decoder"]["args"]
            .as_array_mut()
            .unwrap()
            .extend(["--port-file".into(), path.to_str().unwrap().into()]);
        let rows = [row];
        let r = start_status(&rows);
        send(&r.tx, 1, 480, 48_000);
        until("the first poll is answered", || {
            status_context(&r)["lock"] == json!(false)
        })
        .await;
        r.cancel.cancel();
        let port: u16 = std::fs::read_to_string(&path)
            .expect("the port was written")
            .trim()
            .parse()
            .expect("a port");
        let _ = std::fs::remove_file(&path);
        assert!(
            (1024..=ROW_PORT_MAX).contains(&port),
            "{port} is not in 1024..={ROW_PORT_MAX}"
        );
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
    }
}

/// Plan 56, task 29: the two SatDump rows (`lrpt_decode`, `apt_decode`) on copies of
/// their shipped `modes/*.json`, their program replaced by the fakes. The rows' own
/// blocks are kept — the status fields and events, the `artefacts` block with
/// `when: exit`, the `finish` ask and `ends` — so these tests hold those rows'
/// mechanisms, not a stand-in's, to what the fakes do.
mod satdump_rows {
    use super::*;

    /// The shipped row `id`, as a copy the fake can run.
    fn shipped(id: &str) -> Value {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../modes")
            .join(format!("{id}.json"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    /// `id`'s row with `program` and `args` in place of SatDump's, the rest of the
    /// `keep` blocks left as shipped (its `version`, `launch`, `files` and `options`
    /// always dropped: they name the real program).
    fn fake_row(id: &str, program: &Path, args: &[&str], keep: &[&str]) -> Value {
        let mut r = shipped(id);
        r["decoder"]["programs"] = json!([program.display().to_string()]);
        r["decoder"]["args"] = json!(args);
        let d = r["decoder"].as_object_mut().unwrap();
        for k in [
            "version",
            "launch",
            "files",
            "options",
            "status",
            "artefacts",
            "finish",
        ] {
            if !keep.contains(&k) {
                d.remove(k);
            }
        }
        r
    }

    /// The row `id` running `fake_status` with `order`'s bodies, its shipped status
    /// block kept.
    fn status_row(id: &str, order: &[&str]) -> Value {
        let mut args = vec!["--http_server", "127.0.0.1:$status_port"];
        args.extend(order);
        fake_row(id, &fake("fake_status"), &args, &["status"])
    }

    /// The row `id` running `fake_artefacts` in `mode`, its shipped `artefacts` and
    /// `ends` kept; `patterns` replaces the row's patterns when given.
    fn picture_row(id: &str, mode: &str, patterns: Option<Value>) -> Value {
        let mut r = fake_row(
            id,
            &fake("fake_artefacts"),
            &["--out", "$out_dir", "--settle-ms", "400", mode],
            &["artefacts", "ends"],
        );
        if let Some(p) = patterns {
            r["decoder"]["artefacts"]["patterns"] = p;
        }
        r
    }

    fn store_at(dir: &Path) -> Arc<ArtefactStore> {
        ArtefactStore::open(dir, BurstPolicy::default()).unwrap()
    }

    /// A run of the single row `rows[0]` with the artefact store `store`, as
    /// `artefacts`' module runs one.
    fn start_stored(rows: &[Value]) -> (Running, Arc<ArtefactStore>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = store_at(dir.path());
        let stage =
            ExternalDecodeStage::new(Arc::new(registry(rows))).with_run_dir(dir.path().join("run"));
        let mode = rows[0]["id"].as_str().unwrap().to_string();
        let bus = Arc::new(StreamBus::new(64));
        let out = bus.register(StreamKind::Event, prov());
        let rx_out = bus.subscribe(&out).unwrap();
        let (tx, rx_in) = broadcast::channel(64);
        let context = Arc::new(Mutex::new(json!({})));
        let notes = Arc::new(Mutex::new(Vec::new()));
        let (c, n) = (context.clone(), notes.clone());
        let cancel = CancellationToken::new();
        let run_cancel = cancel.clone();
        let ctx = StageContext::new(SourceId("s".into()))
            .with_note(Arc::new(move |v: Value| {
                let mut cx = c.lock().unwrap();
                for (k, x) in v.as_object().unwrap() {
                    cx[k] = x.clone();
                }
                n.lock().unwrap().push(v);
            }))
            .with_artefacts(store.clone());
        let b = bus.clone();
        let handle = tokio::spawn(async move {
            stage
                .run(
                    json!({ "mode": mode }),
                    vec![rx_in],
                    vec![out],
                    b,
                    run_cancel,
                    ctx,
                )
                .await
        });
        (
            Running {
                tx,
                rx_out,
                context,
                notes,
                bus,
                packets: None,
                cancel,
                handle,
            },
            store,
            dir,
        )
    }

    /// A tiny real shared object exporting the `loader` entry point SatDump's
    /// launcher looks for, built once by the host's C compiler.
    fn stub_plugin() -> &'static [u8] {
        static BYTES: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        BYTES.get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let src = dir.path().join("stub.c");
            let out = dir.path().join("stub.so");
            std::fs::write(&src, "void *loader(void) { return 0; }\n").unwrap();
            let built = std::process::Command::new("cc")
                .args(["-shared", "-fPIC", "-o"])
                .arg(&out)
                .arg(&src)
                .status();
            assert!(
                matches!(built, Ok(s) if s.success()),
                "cc could not build the stub plugin"
            );
            std::fs::read(&out).unwrap()
        })
    }

    /// The stub SatDump: serves the LRPT status body on the address its
    /// `--http_server` names, ignores its input, and exits 0 when the row's finish
    /// ask (SIGINT) arrives. It prints nothing, as SatDump does on stdout.
    const SATDUMP_STUB: &str = r#"#!/usr/bin/env python3
import http.server, json, signal, socket, sys, threading, time
host, port = "127.0.0.1", 0
for i, a in enumerate(sys.argv):
    if a == "--http_server":
        host, _, port = sys.argv[i + 1].rpartition(":")
body = json.dumps({
    "timeout_left": 100,
    "ccsds_conv_concat_decoder": {"deframer_lock": False, "viterbi_ber": 0.1},
    "psk_demod": {"snr": 10.0, "peak_snr": 12.0},
}).encode()
class H(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
listener = socket.socket()
listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
listener.bind((host or "127.0.0.1", int(port)))
listener.listen(16)
server = http.server.ThreadingHTTPServer((host or "127.0.0.1", int(port)), H, bind_and_activate=False)
server.socket.close()
server.socket = listener
threading.Thread(target=server.serve_forever, daemon=True).start()
stop = threading.Event()
signal.signal(signal.SIGINT, lambda *_: stop.set())
signal.signal(signal.SIGTERM, lambda *_: stop.set())
while not stop.is_set():
    time.sleep(0.05)
"#;

    /// A stub SatDump at `<root>/bin/satdump`, with `<root>/lib/satdump/plugins`
    /// holding a loadable `libmeteor_support.so` and a hardware driver the launcher
    /// must leave out. Returns the program's path.
    fn stub_satdump(root: &Path) -> PathBuf {
        let bin = root.join("bin");
        let plugins = root.join("lib/satdump/plugins");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&plugins).unwrap();
        let program = bin.join("satdump");
        std::fs::write(&program, SATDUMP_STUB).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        for f in ["libmeteor_support.so", "libfake_sdr_support.so"] {
            std::fs::write(plugins.join(f), stub_plugin()).unwrap();
        }
        program
    }

    /// The shipped LRPT row run through its shipped launcher, over the stub SatDump
    /// and its stub plugins: the launcher stages the plugins, the status poll reads
    /// the stub's answer, and the row's finish ask (SIGINT) ends the stub cleanly.
    /// This is the mechanism the other coloured tests here replace with fakes,
    /// exercised together rather than one at a time.
    #[tokio::test]
    async fn the_shipped_launcher_runs_with_the_status_poll_and_the_finish_ask() {
        let root = tempfile::tempdir().unwrap();
        let program = stub_satdump(root.path());
        let mut row = shipped("lrpt_decode");
        row["decoder"]["programs"] = json!([program.display().to_string()]);
        row["decoder"]["args"] = json!(["--http_server", "127.0.0.1:$status_port"]);
        // The launcher and its file are kept; the real program's probe, options and
        // artefact patterns are not used by the stub.
        for k in ["version", "options", "artefacts"] {
            row["decoder"].as_object_mut().unwrap().remove(k);
        }
        let rows = [row];
        let dir = tempfile::tempdir().unwrap();
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)))
            .with_run_dir(dir.path().join("run"));
        let mut r = start(stage, "lrpt_decode");
        send(&r.tx, 1, 480, 48_000);
        let ev = next_event(&mut r.rx_out, 10)
            .await
            .expect("the status poll's first event");
        assert_eq!(ev["protocol"], "lrpt", "{ev}");
        assert_eq!(ev["lock"], false, "{ev}");
        // The input ends: the row's `finish` ask reaches the stub, which exits 0.
        drop(r.tx);
        let out = result_within(r.handle, 15).await;
        assert!(
            matches!(out, Ok(())),
            "the run did not end cleanly: {out:?}"
        );
        let cx = r.context.lock().unwrap()["external"]["status"].clone();
        assert_eq!(cx["lock"], false, "{cx}");
        assert!(cx.get("failed").is_none(), "a failed poll: {cx}");
    }

    /// The LRPT row's status: `lock` false then true from SatDump's saved bodies, as
    /// the row's own `fields` (the list form over both pipelines) and `events` read
    /// them.
    #[tokio::test]
    async fn the_lrpt_row_locks_from_the_saved_bodies() {
        let rows = [status_row("lrpt_decode", &["no-lock", "locked"])];
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)));
        let mut r = start(stage, "lrpt_decode");
        send(&r.tx, 1, 480, 48_000);
        let first = next_event(&mut r.rx_out, 5).await.expect("a first event");
        assert_eq!(first["protocol"], "lrpt", "{first}");
        assert_eq!(first["handler"], "fake_status", "{first}");
        assert_eq!(first["lock"], false, "{first}");
        assert_eq!(first["ber"], 0.306396484375, "{first}");
        let second = next_event(&mut r.rx_out, 5).await.expect("a lock event");
        assert_eq!(second["lock"], true, "{second}");
        assert_eq!(
            second["summary"], "LRPT lock true · BER 0.010 · SNR 24.2 dB",
            "{second}"
        );
        r.cancel.cancel();
        let cx = r.context.lock().unwrap()["external"]["status"].clone();
        assert_eq!(cx["lock"], true, "{cx}");
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
    }

    /// The APT row's status: `unsynced_lines` under `noaa_apt_decoder`, and no event
    /// (the row names none).
    #[tokio::test]
    async fn the_apt_row_reads_its_unsynced_lines() {
        let rows = [status_row("apt_decode", &["apt"])];
        let stage = ExternalDecodeStage::new(Arc::new(registry(&rows)));
        let mut r = start(stage, "apt_decode");
        send(&r.tx, 1, 480, 48_000);
        until("the poll reads the APT body", || {
            r.context.lock().unwrap()["external"]["status"]["unsynced_lines"] == json!(52)
        })
        .await;
        assert!(
            next_event(&mut r.rx_out, 1).await.is_none(),
            "the APT row names no event, so a poll makes none"
        );
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
    }

    /// A row whose program ends its own run (`ends`): the LRPT copy's fake writes its
    /// channel picture and dataset, exits 0 a second in with its input still open, and
    /// the run ends cleanly — the files stored under their paths with `when: exit`,
    /// the context noting the early end. The run's length is far under the row's 900 s
    /// timeout, which is what the how-to tells an operator to read.
    #[tokio::test]
    async fn the_lrpt_row_ending_early_stores_its_products() {
        let rows = [picture_row("lrpt_decode", "satdump-end", None)];
        let (r, store, _dir) = start_stored(&rows);
        let started = std::time::Instant::now();
        send(&r.tx, 1, 480, 48_000);
        assert!(
            matches!(result_within(r.handle, 10).await, Ok(())),
            "the fake's early exit 0 failed the run"
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            r.context.lock().unwrap()["ended"],
            "the program finished",
            "{:?}",
            r.notes.lock().unwrap()
        );
        // The fake sleeps a second before its exit: the job's context says how long
        // the run took, which is what the how-to tells an operator of an early end
        // to read.
        let ran_ms = r.context.lock().unwrap()["ran_ms"].clone();
        assert!(
            ran_ms.as_u64().is_some_and(|n| (900..10_000).contains(&n)),
            "the run's length was not noted: {ran_ms}"
        );
        let stored: Vec<String> = store.list().iter().map(|rec| rec.file.clone()).collect();
        assert!(
            stored.contains(&"MSU-MR/MSU-MR-1.png".to_string()),
            "{stored:?}"
        );
        assert!(stored.contains(&"dataset.json".to_string()), "{stored:?}");
    }

    /// The APT copy's early end: `APT-A.png`, `product.cbor` and `dataset.json` are
    /// stored at the top of its output directory.
    #[tokio::test]
    async fn the_apt_row_ending_early_stores_its_products() {
        let rows = [picture_row("apt_decode", "satdump-apt-end", None)];
        let (r, store, _dir) = start_stored(&rows);
        send(&r.tx, 1, 480, 48_000);
        assert!(matches!(result_within(r.handle, 10).await, Ok(())));
        assert_eq!(r.context.lock().unwrap()["ended"], "the program finished");
        let stored: Vec<String> = store.list().iter().map(|rec| rec.file.clone()).collect();
        for want in ["APT-A.png", "product.cbor", "dataset.json"] {
            assert!(stored.contains(&want.to_string()), "{want}: {stored:?}");
        }
    }

    /// A non-zero exit is a failed run, nothing stored, and the failure's text holds
    /// no escape code although the fake's stderr carried colour ones.
    #[tokio::test]
    async fn a_satdump_row_whose_program_exits_3_fails_without_escape_codes() {
        let rows = [picture_row("lrpt_decode", "satdump-exit3", None)];
        let (r, store, _dir) = start_stored(&rows);
        send(&r.tx, 1, 480, 48_000);
        let out = result_within(r.handle, 10).await;
        let Err(StageError::Failed(m)) = out else {
            panic!("a non-zero exit did not fail the run: {out:?}");
        };
        assert!(!m.contains('\u{1b}'), "escape codes in the failure: {m:?}");
        assert!(store.list().is_empty(), "{:?}", store.list());
        assert!(r.context.lock().unwrap()["ended"].is_null());
    }

    /// The input's end: the row's `finish` ask (its `term`/`int`) reaches the program,
    /// which finishes its work, writes its picture and exits 0 — a clean end whose
    /// files are stored. The frames are sent over a second so the fake has installed
    /// its handler before its input ends, as a real program's long input does.
    #[tokio::test]
    async fn the_lrpt_rows_input_ending_asks_its_program_to_finish() {
        let mut row = fake_row(
            "lrpt_decode",
            &fake("fake_finish"),
            &["--out", "$out_dir", "--finish-ms", "300", "eof"],
            &["artefacts", "finish", "ends"],
        );
        row["decoder"]["artefacts"]["patterns"] = json!(["a/*.png"]);
        let rows = [row];
        let (r, store, _dir) = start_stored(&rows);
        for _ in 0..10 {
            send(&r.tx, 1, 480, 48_000);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        drop(r.tx);
        let out = result_within(r.handle, 10).await;
        assert!(
            matches!(out, Ok(())),
            "the input's end did not finish the run cleanly: {out:?}"
        );
        until("the finished picture is stored", || {
            store.list().iter().any(|rec| rec.file == "a/done.png")
        })
        .await;
    }

    /// The same row with its finish ask changed to `term`: the fake segfaults on
    /// SIGTERM, so the run fails and stores nothing. The fake follows the one
    /// measurement of 1.2.2 on SIGTERM, a stop of an LRPT run mid-run. At the
    /// input's end, through the shipped launcher with `--finish_processing`, a real
    /// run did not crash here. The shipped row asks `int` for the measured path.
    #[tokio::test]
    async fn the_lrpt_rows_input_ending_with_a_term_ask_fails() {
        let mut row = fake_row(
            "lrpt_decode",
            &fake("fake_finish"),
            &["--out", "$out_dir", "--finish-ms", "300", "eof"],
            &["artefacts", "finish", "ends"],
        );
        row["decoder"]["finish"]["signal"] = json!("term");
        row["decoder"]["artefacts"]["patterns"] = json!(["a/*.png"]);
        let rows = [row];
        let (mut r, store, _dir) = start_stored(&rows);
        send(&r.tx, 1, 480, 48_000);
        // The pid line says the fake's handlers are in place. An ask that lands before
        // them is a plain kill, not the crash this test is about, and the run would
        // fail for the wrong reason.
        next_event(&mut r.rx_out, 10).await.expect("the pid line");
        drop(r.tx);
        match result_within(r.handle, 10).await {
            Err(StageError::Failed(m)) => {
                assert!(
                    m.contains("signal") || m.contains("11"),
                    "the crash is not named: {m}"
                );
            }
            other => panic!("the term ask did not crash the fake: {other:?}"),
        }
        assert!(store.list().is_empty(), "{:?}", store.list());
    }

    /// A stop while the program needs longer than the stop allows: the job stops
    /// within the stop's bound, nothing is stored (its `when: exit` block takes
    /// nothing of a stopped program), and its context counts the files it left.
    #[tokio::test]
    async fn a_stopped_satdump_row_stores_nothing_and_counts_the_files_left() {
        // The shipped stop path: the row's own `finish` ask (SIGINT), then the
        // stop's 2 s grace. The fake takes the signal and goes on working, so the
        // grace runs out and the kill takes what it left.
        let mut row = picture_row("lrpt_decode", "satdump-stop", None);
        row["decoder"]["finish"] = shipped("lrpt_decode")["decoder"]["finish"].clone();
        let rows = [row];
        let (r, store, _dir) = start_stored(&rows);
        send(&r.tx, 1, 480, 48_000);
        tokio::time::sleep(Duration::from_millis(700)).await;
        let started = std::time::Instant::now();
        r.cancel.cancel();
        assert!(matches!(
            result_within(r.handle, 10).await,
            Err(StageError::Cancelled)
        ));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert!(store.list().is_empty(), "{:?}", store.list());
        let left = r.context.lock().unwrap()["external"]["artefacts"]["left"].clone();
        assert_eq!(left, json!(3), "the files left: {left}");
    }
}
