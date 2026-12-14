//! The web app's end-to-end scenarios (`crates/zeta-ui/tests/e2e/ui.py`, Playwright with
//! headless Chromium) against a real `zeta serve` with the `tone`, `aprs`, `wfm` and `pocsag`
//! fixtures (`wfm`: a 1 kHz tone, wideband FM with pilot, 240 kHz, 2 s looping, at 104.9 MHz;
//! `pocsag`: one 1200-baud alphanumeric page `HELLO ZETA` to address 1234567, function 3, at
//! 48 kHz, looping, at 148.6375 MHz) and `speech` fixtures (`speech`: a 2 s pause then 3 s of
//! speech-like bursts, wideband FM with pilot, 240 kHz, looping, at 104.7 MHz), `retune`
//! (the `tone` recording relabelled at 250 MHz and tunable over 200-300 MHz: a tune moves its
//! capture's centre) and `scanner` (the `tone` recording tunable over 50-150 MHz, the source
//! the page's automatic scans pick for a view around `tone`: `retune` sorts first in
//! `source_list` but its range does not contain 100 MHz) and `cb` (the `tone` recording
//! relabelled at 476.9 MHz, channel 20 of the CB plan), `quiet` (1 s of low complex noise at
//! 20 MHz, which `measure` labels `noise`; see [`quiet_fixture`]), `fsk` (framed 2-FSK at
//! 433.92 MHz, the Bits pane's; see [`fsk_fixture`]), `dmr` (a DMR repeater with a call on
//! each slot, at 450 MHz; see [`dmr_fixture`]), `rds` (a broadcast station with RDS at
//! 106.1 MHz, 480 kHz; see [`rds_fixture`]), and `--modes-dir` holding the
//! `fake_pos` program row (zeta-ext's `fake_lines`, printing two fixes of one sonde 2 s into a
//! job; see [`fake_pos_row`]) and `fake_pictures` (zeta-ext's `fake_artefacts` in its `page`
//! mode, whose artefact sweep stores two whole PNGs; see [`fake_pictures_row`]),
//! `--handlers-dir` holding `alt`, a second handler of
//! `aprs_decode` with no packet output, and `ts_fake`, `ts_fake_bursty` and
//! `ts_fake_stepping`, stand-in multiplexes for `dvbt_decode` (see [`fake_handlers`]), and `--sets-dir` holding
//! [`fake_sets`]' `two_sources`, and
//! `kiwi`, a KiwiSDR on 127.0.0.1 (zeta-source-kiwi's `FakeKiwi`, see [`start_fake_kiwi`]),
//! whose waterfall draws [`KIWI_CARRIERS`] where they sit in the view asked (their
//! frequencies passed to ui.py in `ZETA_UI_KIWI_CARRIERS`); the node's state directory is passed to ui.py in
//! `ZETA_UI_STATE_DIR`. That node's station is the demo station ([`DEMO_STATION`],
//! `station_set` once it is up), and its `--knowledge-acma` is zeta-ext's register stub
//! (`testing::acma_stub`) on 127.0.0.1 ([`serve_register`]: [`fake_register_rows`] and a band
//! plan segment about the tone). That node has a fake
//! `voiced` (`--stt-socket`, zeta-speech's `FakeDaemon`) answering `ok:what sources are there`
//! to every valid staged WAV; a second node without a speech daemon, with only the `speech`
//! fixture, is passed in `ZETA_UI_URL_NOSTT`; a third node with the `cb` fixture whose
//! `--llm-url` is a request-keyed fake model (zeta-agent's `serve_by_request` with
//! [`fake_llm_scripts`]) is passed in `ZETA_UI_URL_LLM`.
//!
//! The scenarios run in [`SHARDS`] shards at once (`ZETA_UI_SHARDS=<n>` overrides), each
//! against its own set of those nodes and its own Chromium: ui.py's `SHARD_STARTS` cuts the
//! scenarios into contiguous blocks. A shard still running after [`shard_deadline`] of wall
//! clock (450 s with five shards, longer with fewer: 450 s times five over the shard count),
//! or `ZETA_UI_DEADLINE_S` seconds when set, is killed and the test fails; ui.py runs
//! unbuffered, so a killed shard still shows the scenarios it passed. `ZETA_UI_ONLY=a,b` runs
//! only those scenarios, in one shard.
//!
//! Skipped, with `ui e2e skipped: <reason>` on stdout, only when Playwright for `python3` or
//! its Chromium is missing. `python3` runs without `-I`: Playwright is commonly installed in
//! the user site-packages, which `-I` hides.

mod common;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use common::{ServeProc, speech_fixture};
use zeta_ext::testing::acma_stub::{self, Mode};
use zeta_source_kiwi::testing::{FakeCarrier, FakeKiwi, FakeScript, FakeWf};
use zeta_speech::testing::FakeDaemon;

const SECRET: &str = "ui-secret-0123456789";
/// What the fake speech daemon "hears" in every recording.
const SPOKEN: &str = "what sources are there";
/// Unix socket paths are limited to 108 bytes.
const SOCKET_PATH_MAX: usize = 100;

/// The `wfm` fixture: its IQ rate and the rate of the tone it carries.
const WFM_RATE: u32 = 240_000;
const WFM_AUDIO_RATE: u32 = 48_000;

/// Peak |sample| a recording of the fake microphone's tone must exceed.
const MIN_PEAK: i32 = 1000;

/// What the real daemon is handed: `file:<absolute path>` naming a 16 kHz mono s16le PCM WAV
/// with the canonical 44-byte header. Also requires a non-silent recording.
fn check_staged_wav(line: &str) -> Result<(), String> {
    let line = line.trim_end_matches(['\n', '\r']);
    let path = line
        .strip_prefix("file:")
        .ok_or_else(|| format!("unexpected command {line:?}"))?;
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(format!("staged path {} is not absolute", path.display()));
    }
    let wav = std::fs::read(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    if wav.len() < 44 || &wav[0..4] != b"RIFF" || &wav[8..16] != b"WAVEfmt " {
        return Err(format!("{} is not a RIFF/WAVE file", path.display()));
    }
    let u16_at = |at: usize| u16::from_le_bytes([wav[at], wav[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes(wav[at..at + 4].try_into().unwrap());
    let fmt = (u32_at(16), u16_at(20), u16_at(22), u32_at(24), u16_at(34));
    if fmt != (16, 1, 1, 16_000, 16) {
        return Err(format!(
            "fmt (chunk, format, channels, rate, bits) {fmt:?}, want (16, 1, 1, 16000, 16)"
        ));
    }
    if &wav[36..40] != b"data" || u32_at(40) as usize != wav.len() - 44 {
        return Err("data chunk missing or its length is wrong".to_string());
    }
    let peak = wav[44..]
        .chunks_exact(2)
        .map(|b| i32::from(i16::from_le_bytes([b[0], b[1]])).abs())
        .max()
        .unwrap_or(0);
    if peak <= MIN_PEAK {
        return Err(format!("recording is silent (peak {peak})"));
    }
    Ok(())
}

/// A fake `voiced` at `path` (zeta-speech's [`FakeDaemon`]): answers `ok:<SPOKEN>` to a
/// `file:` line naming a valid staged WAV ([`check_staged_wav`]), `error:<reason>` to any
/// other `file:` line, and `error:unknown command` to `languages` (as `local-voice` does).
/// Serves as long as the test process lives.
fn fake_voiced(path: &Path) -> FakeDaemon {
    FakeDaemon::start(path, |line| {
        Some(match line.strip_prefix("file:") {
            None => "error:unknown command\n".to_string(),
            Some(_) => match check_staged_wav(line) {
                Ok(()) => format!("ok:{SPOKEN}\n"),
                Err(reason) => format!("error:{reason}\n"),
            },
        })
    })
}

/// A directory short enough to hold a Unix socket: the usual temp dir, else cargo's target tmp.
fn socket_dir() -> tempfile::TempDir {
    let fits = |d: &tempfile::TempDir| {
        d.path().as_os_str().len() + "/voiced.sock".len() <= SOCKET_PATH_MAX
    };
    let dir = tempfile::tempdir().unwrap();
    if fits(&dir) {
        return dir;
    }
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    assert!(
        fits(&dir),
        "no temp dir short enough for a Unix socket: {}",
        dir.path().display()
    );
    dir
}

/// Why the e2e run cannot happen on this machine, if it cannot.
fn skip_reason() -> Option<String> {
    let import = Command::new("python3")
        .args(["-c", "import playwright.sync_api"])
        .output();
    match import {
        Err(e) => return Some(format!("python3 not runnable: {e}")),
        Ok(out) if !out.status.success() => {
            return Some("python3 cannot import playwright.sync_api".to_string());
        }
        Ok(_) => {}
    }
    let Some(home) = std::env::var_os("HOME") else {
        return Some("HOME is not set".to_string());
    };
    let cache = Path::new(&home).join(".cache/ms-playwright");
    let has_chromium = std::fs::read_dir(&cache)
        .map(|dir| {
            dir.filter_map(Result::ok)
                .any(|e| e.file_name().to_string_lossy().starts_with("chromium"))
        })
        .unwrap_or(false);
    if !has_chromium {
        return Some(format!("no chromium* under {}", cache.display()));
    }
    None
}

/// The `tone` recording (zeta-source-file's fixture) as `<stem>.sigmf-{meta,data}` in `dir`,
/// labelled at `center_hz`; the meta path.
fn tone_at(dir: &Path, stem: &str, center_hz: u64) -> PathBuf {
    let tone = zeta_source_file::fixtures::write_tone(dir);
    let meta = std::fs::read_to_string(&tone).expect("read tone meta");
    let field = "\"core:frequency\":100000000";
    assert!(meta.contains(field), "tone meta without {field}: {meta}");
    let meta = meta.replace(field, &format!("\"core:frequency\":{center_hz}"));
    std::fs::copy(
        tone.with_extension("sigmf-data"),
        dir.join(format!("{stem}.sigmf-data")),
    )
    .expect("copy tone data");
    let path = dir.join(format!("{stem}.sigmf-meta"));
    std::fs::write(&path, meta).expect("write meta");
    path
}

#[test]
fn quiet_fixture_measures_as_noise() {
    let dir = tempfile::tempdir().unwrap();
    let meta = quiet_fixture(dir.path());
    let out = Command::new(env!("CARGO_BIN_EXE_zeta"))
        .arg("--state-dir")
        .arg(dir.path().join("state"))
        .arg("--source-file")
        .arg(format!("quiet={}", meta.display()))
        .args([
            "job",
            "start",
            "--kind",
            "measure",
            "--source",
            "quiet",
            "--center-hz",
            "20000000",
            "--bandwidth-hz",
            "9600",
            "--then-tail",
            "1,3000",
        ])
        .output()
        .expect("run zeta");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "zeta exited {}:\n{stdout}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_str(&stdout).expect("JSON on stdout");
    let label = &v[1]["value"]["frames"][0]["payload"]["label"]["name"];
    assert_eq!(label, "noise", "{stdout}");
}

/// The `quiet` recording as `quiet.sigmf-{meta,data}` in `dir`, labelled at 20 MHz: 48 000
/// samples (1 s at 48 kHz) of complex noise, each part uniform in -0.01..0.01 from the LCG
/// [`zeta_dsp::fixtures::awgn_real`] uses (seed 7), so `measure` labels it `noise`; the
/// meta path.
fn quiet_fixture(dir: &Path) -> PathBuf {
    let mut state: u64 = 7;
    let mut u = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let unit = ((state >> 11) + 1) as f64 / (1u64 << 53) as f64;
        ((unit * 2.0 - 1.0) * 0.01) as f32
    };
    let iq: Vec<num_complex::Complex<f32>> = (0..48_000)
        .map(|_| num_complex::Complex::new(u(), u()))
        .collect();
    zeta_dsp::fixtures::write_fixture(dir, "quiet", &iq, 48_000, 20_000_000)
}

/// Frames in the `fsk` fixture.
const FSK_FRAMES: usize = 8;
/// Body bytes of each `fsk` frame.
const FSK_BODY_BYTES: usize = 136;
/// The `fsk` frames' sync word.
const FSK_SYNC: u16 = 0x2DD4;

/// The `fsk` recording as `fsk.sigmf-{meta,data}` in `dir`, labelled at 433.92 MHz: 64 bits
/// of `01` alternation (the slicer's preamble), then [`FSK_FRAMES`] frames of [`FSK_SYNC`],
/// [`FSK_BODY_BYTES`] pseudo-random bytes (an xorshift from a fixed seed; a body that would
/// put the sync anywhere but at a frame start is drawn again) and the CRC-16-CCITT of the
/// body, as 2-FSK at 4800 Bd with 2400 Hz deviation and a 50 ms gap, at 48 kHz (a period of
/// 1120 bits); the meta path.
fn fsk_fixture(dir: &Path) -> PathBuf {
    use zeta_dsp::crc::{CRC16_CCITT, crc};
    let mut s: u64 = 0x2DD4_0001_9E37_79B9;
    let mut bytes: Vec<u8> = vec![0x55; 8];
    let sync = FSK_SYNC.to_be_bytes();
    let mut made = 0;
    while made < FSK_FRAMES {
        let body: Vec<u8> = (0..FSK_BODY_BYTES)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                (s >> 24) as u8
            })
            .collect();
        let mut frame = sync.to_vec();
        frame.extend(&body);
        frame.extend((crc(&CRC16_CCITT, &body) as u16).to_be_bytes());
        // The sync anywhere in the frame but its start, at any bit offset, redraws it.
        let bits: Vec<u8> = frame
            .iter()
            .flat_map(|b| (0..8).rev().map(move |i| (b >> i) & 1))
            .collect();
        let stray = (1..=bits.len() - 16).any(|i| {
            bits[i..i + 16]
                .iter()
                .fold(0u16, |w, &b| (w << 1) | u16::from(b))
                == FSK_SYNC
        });
        if stray {
            continue;
        }
        bytes.extend(frame);
        made += 1;
    }
    let bits: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let spec = zeta_dsp::synth::SynthSpec::Fsk {
        symbol_rate_baud: 4800,
        deviation_hz: 2400.0,
        order: 2,
        bits,
        repeat: 1,
        gap_ms: 50,
    };
    let iq = zeta_dsp::synth::synthesise(
        &spec,
        &zeta_dsp::synth::Impairments::default(),
        48_000,
        433_920_000,
    );
    zeta_dsp::fixtures::write_fixture(dir, "fsk", &iq, 48_000, 433_920_000)
}

/// The `dmr` fixture's centre.
const DMR_CENTER_HZ: u64 = 450_000_000;

/// A DMR repeater's recording, as the synthesiser makes it (the `dmr` family), at 48 kHz
/// labelled at [`DMR_CENTER_HZ`]: colour code 5, a call from radio 9990001 to talkgroup 9990
/// on slot 1 and one from 9990002 to 9991 on slot 2, both clear (under 1 MB in `dir`); the
/// meta path.
fn dmr_fixture(dir: &Path) -> PathBuf {
    use zeta_dsp::synth::{DmrSecondCall, Impairments, SynthSpec, synthesise};
    let spec = SynthSpec::Dmr {
        color_code: 5,
        src: 9_990_001,
        dst: 9990,
        superframes: 3,
        origin: zeta_dsp::dmr::Origin::Repeater,
        second: Some(DmrSecondCall {
            src: 9_990_002,
            dst: 9991,
            encrypted: false,
        }),
        encrypted: false,
        idle: false,
        control: false,
        talker_alias: false,
    };
    let iq = synthesise(&spec, &Impairments::default(), 48_000, DMR_CENTER_HZ);
    zeta_dsp::fixtures::write_fixture(dir, "dmr", &iq, 48_000, DMR_CENTER_HZ)
}

/// The `cbvoice` fixture's capture centre: `uhf_cb_au` channel 20.
const CBVOICE_CENTER_HZ: u64 = 476_900_000;

/// Voice on a CB channel: [`speech_like`](zeta_dsp::fixtures::speech_like) frequency
/// modulated at 2500 Hz deviation, 700 Hz above [`CBVOICE_CENTER_HZ`], keyed on for 2 s and
/// off for 2 s (the carrier stays up, unmodulated: a box over both periods still reads as
/// FM), 8 s at 48 kHz, looped by the file source; the meta path.
fn cbvoice_fixture(dir: &Path) -> PathBuf {
    const RATE: u32 = 48_000;
    let mut audio = zeta_dsp::fixtures::speech_like(RATE, 8.0);
    for (n, a) in audio.iter_mut().enumerate() {
        // Off for the second 2 s of every 4.
        if (n / RATE as usize / 2) % 2 == 1 {
            *a = 0.0;
        }
    }
    let iq = zeta_dsp::synth::nbfm_modulate(&audio, RATE, RATE, 2500.0, 700.0);
    zeta_dsp::fixtures::write_fixture(dir, "cbvoice", &iq, RATE, CBVOICE_CENTER_HZ)
}

/// The `rds` fixture's centre, its station's, and its IQ rate (wide enough that
/// `wfm_demod`'s band fits the capture).
const RDS_CENTER_HZ: u64 = 106_100_000;
const RDS_RATE: u32 = 480_000;

/// A broadcast station with RDS as the synthesiser makes it
/// ([`rds_station_iq`](zeta_dsp::synth::rds_station_iq): PI 2AB1, PS `ZETA FM`, a 1 kHz tone
/// in the audio), 25 dB over noise, at [`RDS_CENTER_HZ`]: 5.25 s at [`RDS_RATE`] (about
/// 20 MB in `dir`), looped by the file source; the meta path.
fn rds_fixture(dir: &Path) -> PathBuf {
    let mut iq =
        zeta_dsp::synth::rds_station_iq(0x2AB1, "ZETA FM ", "HELLO FROM ZETASDR", RDS_RATE);
    zeta_dsp::synth::awgn(&mut iq, 25.0, 17);
    zeta_dsp::fixtures::write_fixture(dir, "rds", &iq, RDS_RATE, RDS_CENTER_HZ)
}

/// Recording `meta` (a `<name>.sigmf-meta` written by `write_fixture`) labelled at
/// `center_hz` as `<stem>.sigmf-{meta,data}` beside it, its data hard-linked (copied where a
/// link fails); the new meta path.
fn relabel(meta: &Path, stem: &str, center_hz: u64) -> PathBuf {
    let dir = meta.parent().expect("meta in a directory");
    let text = std::fs::read_to_string(meta).expect("read meta");
    let mut v: serde_json::Value = serde_json::from_str(&text).expect("meta JSON");
    for c in v["captures"].as_array_mut().expect("meta captures") {
        c["core:frequency"] = center_hz.into();
    }
    let data = dir.join(format!("{stem}.sigmf-data"));
    let from = meta.with_extension("sigmf-data");
    if std::fs::hard_link(&from, &data).is_err() {
        std::fs::copy(&from, &data).expect("copy data");
    }
    let path = dir.join(format!("{stem}.sigmf-meta"));
    std::fs::write(&path, serde_json::to_string(&v).unwrap()).expect("write meta");
    path
}

/// An analog PAL video recording, as gen_video writes it: 26 fields (13 whole frames, so the
/// file loops without a seam) of the test card, FM at 1.5 MHz per volt, 8 MHz at 100 MHz,
/// noise 25 dB under the carrier (about 33 MB in `dir`).
fn video_fixture(dir: &Path) -> PathBuf {
    use zeta_dsp::synth::{Impairments, SynthSpec, synthesise};
    use zeta_dsp::video_fm::VideoStandard;
    let spec = SynthSpec::Video {
        standard: VideoStandard::Pal,
        deviation_hz: 1.5e6,
        subcarrier_hz: None,
        rate_hz: 8_000_000,
        fields: 26,
        preemphasis: true,
    };
    let imp = Impairments {
        snr_db: Some(25.0),
        ..Impairments::default()
    };
    let iq = synthesise(&spec, &imp, 8_000_000, 100_000_000);
    zeta_dsp::fixtures::write_fixture(dir, "video", &iq, 8_000_000, 100_000_000)
}

/// Wall-clock limit on each shard's ui.py run. One run of every scenario took 575-615 s on
/// 2026-11-08 (the limit was 690 s); split in two shards it took about 260 s, and about 310 s
/// pinned to two CPUs (`taskset -c 0,1`, as on CI's runners). On 2026-11-19, 233 scenarios
/// took 405 s and 420 s in two shards, and in three (SHARDS) 294 s, 247 s and 291 s, or 420 s
/// at most pinned to two CPUs. On 2026-11-22, 262 scenarios summed 981 s: the third of three
/// shards went past this, so there are four (SHARDS), 251 s, 258 s, 253 s and 249 s, or 315 s
/// at most pinned to four CPUs (`taskset -c 0-3`); pinned to two, the suite is CPU-bound and
/// a shard passes this whether there are three or four. On 2026-11-26, 283 scenarios summed
/// about 1215 s (plan 49 added about 20, and the `rds` source): four shards came to 304-334 s
/// on a loaded host (load average 18-23), so there are five (SHARDS), 232-280 s each. Each
/// shard prints its own time: move
/// SHARD_STARTS from a `ZETA_UI_PROFILE` run, or add a shard, before raising this. CI's hosted
/// runner takes about 1.8 times as long per scenario (2026-11-22: shards at 426-450 s), so
/// `ci.yml` sets its own `ZETA_UI_DEADLINE_S` instead of moving this.
///
/// This is the limit with [`SHARDS`] shards. With fewer shards each holds more scenarios, so
/// the limit grows in proportion ([`shard_deadline`]).
const DEADLINE: Duration = Duration::from_secs(450);

/// The shards run at once by default (ui.py's `SHARD_STARTS` says where each begins), each
/// with its own nodes and Chromium: the scenarios mostly wait on fixtures played in real time,
/// so the runs share a 2-CPU runner.
const SHARDS: usize = 5;

/// Waits for `child` until `deadline`, killing it then; its exit status (None when killed)
/// and everything it wrote. Its pipes are drained on threads so it never blocks on them.
fn wait_with_deadline(
    mut child: Child,
    deadline: Duration,
) -> (Option<ExitStatus>, String, String) {
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let out = drain(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let err = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll ui.py") {
            break Some(status);
        }
        if started.elapsed() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    (
        status,
        out.join().unwrap_or_default(),
        err.join().unwrap_or_default(),
    )
}

/// The `fake_pos` mode row: a `json_lines` program row run by zeta-ext's `fake_lines` (pinned
/// with `ZETA_HANDLER_FAKE_LINES`), whose events carry a `position`.
///
/// The row is `ready` on this node, so identify, watch and classify see it in every scenario,
/// and with `proof: event` it would "prove" itself on any signal (`fake_lines` prints its lines
/// whatever the input). It is shaped so those sweeps never try it on the suite's boxes: a
/// 40 kHz `min_hz` does not fit the ~12.5 kHz boxes they draw (`skipped_band`), the far centre
/// (999 MHz) takes away the score's centre term and an empty `modulation` its layer-1 term.
/// The map scenarios start it explicitly at its own 40 kHz width on `tone`.
fn fake_pos_row() -> serde_json::Value {
    serde_json::json!({
        "id": "fake_pos",
        "name": "Fake positions (UI tests)",
        "family": "general",
        "band": {"bandwidth_hz": 40000, "centers_hz": [999000000], "min_hz": 40000},
        "modulation": [],
        "label": "FAKE",
        "protocol": "fake_pos",
        "decoder": {
            "kind": "program",
            "programs": ["fake_lines"],
            "args": [],
            "input": {"stream": "iq", "format": "cs16", "rate_hz": 48000, "via": "stdin",
                      "container": "raw"},
            "output": {"via": "stdout", "port": null, "parser": "json_lines"},
            "install": {"url": "https://example.invalid/fake", "debian": null,
                        "fedora": null, "brew": null}
        },
        "event": {
            "schema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string"},
                    "lat": {"type": "number"},
                    "lon": {"type": "number"},
                    "alt": {"type": "number"}
                }
            },
            "summary": "{id} {lat:.2},{lon:.2}"
        },
        "position": {"lat": "lat", "lon": "lon", "alt_m": "alt"},
        "identify": {"proof": "event", "min_events": 1, "dwell_ms": 3000,
                     "min_span_ms": 1000, "quick": null},
        "catalogue": [],
        "test": null
    })
}

/// The `fake_pictures` mode row: a `json_lines` program row run by zeta-ext's
/// `fake_artefacts` (pinned with `ZETA_HANDLER_FAKE_ARTEFACTS`) in its `page` mode,
/// which writes two whole PNGs under a subdirectory of its run's output directory
/// for the artefact sweep to store (`decoder.artefacts`), so the page's rows meet a
/// record whose `file` keeps its directory prefix. Shaped like [`fake_pos_row`] so
/// no automatic sweep tries it; the page's scenarios start it at its own 40 kHz
/// width on `tone`.
fn fake_pictures_row() -> serde_json::Value {
    serde_json::json!({
        "id": "fake_pictures",
        "name": "Fake pictures (UI tests)",
        "family": "general",
        "band": {"bandwidth_hz": 40000, "centers_hz": [999000000], "min_hz": 40000},
        "modulation": [],
        "label": "PIC",
        "protocol": "fake_pictures",
        "decoder": {
            "kind": "program",
            "programs": ["fake_artefacts"],
            "args": ["--out", "$out_dir", "--settle-ms", "300", "page"],
            "input": {"stream": "iq", "format": "cs16", "rate_hz": 48000, "via": "stdin",
                      "container": "raw"},
            "output": {"via": "stdout", "port": null, "parser": "json_lines"},
            "artefacts": {"patterns": ["*/*.png"], "settle_ms": 300},
            "install": {"url": "https://example.invalid/fake", "debian": null,
                        "fedora": null, "brew": null}
        },
        "event": {
            "schema": {
                "type": "object",
                "properties": {
                    "text": {"type": "string"},
                    "file": {"type": "string"},
                    "n": {"type": "integer"}
                }
            },
            "summary": "{file}"
        },
        "identify": {"proof": "event", "min_events": 1, "dwell_ms": 3000,
                     "min_span_ms": 1000, "quick": null},
        "catalogue": [],
        "test": null
    })
}

/// The `tone` fixture's centre (`common::ServeProc` adds it as `tone`).
const TONE_HZ: u64 = 100_000_000;

/// The demo station, Brisbane Airport: lat, lon, alt_m. The node is `station_set` to it once
/// it is up.
const DEMO_STATION: (f64, f64, f64) = (-27.3842, 153.1175, 4.0);

/// The synthetic sites' distances from the demo station: the hill (north-west), the ridge
/// (east), and the receiver (as far south as east).
const SITE_HILL_KM: f64 = 9.0;
const SITE_RIDGE_KM: f64 = 20.0;
const SITE_RX_KM: f64 = 8.0;
/// Kilometres per degree of latitude (mean Earth radius).
const KM_PER_DEG: f64 = 111.195;

/// The point `north_km` north and `east_km` east of the demo station (flat-Earth offsets,
/// close enough at these distances): `(lat, lon)`.
fn from_demo_station(north_km: f64, east_km: f64) -> (f64, f64) {
    let (lat, lon, _) = DEMO_STATION;
    let lat_deg = north_km / KM_PER_DEG;
    let lon_deg = east_km / (KM_PER_DEG * lat.to_radians().cos());
    (lat + lat_deg, lon + lon_deg)
}

/// How far below the tone the hill licence's second frequency sits (its `rx`, well outside the
/// tone's band, so never a candidate there).
const PAIRED_OFFSET_HZ: u64 = 4_600_000;
/// The stub's band plan segment about the tone reaches this far either side of it.
const PLAN_HALF_SPAN_HZ: u64 = 1_000_000;
/// The services of that segment (synthetic), in the register's `services_json` shape.
const PLAN_SERVICES: &str = r#"[{"name": "FIXED", "primary": true}, {"name": "MOBILE", "primary": true}, {"name": "RADIOLOCATION", "primary": false}]"#;

/// What the register stub answers (`acma_stub::COLUMNS` order), synthetic: on the tone's band
/// a `tx` `16K0F1D` 9 km north-west of the demo station with callsign `XX4EX`, a `tx`
/// `12K5A3E` 20 km east, and an `rx` row (never lit); and the hill licence's `rx` frequency
/// [`PAIRED_OFFSET_HZ`] below the tone (its `related.paired`). Nothing else.
fn fake_register_rows() -> Vec<serde_json::Value> {
    use serde_json::json;
    let diagonal = SITE_HILL_KM * std::f64::consts::FRAC_1_SQRT_2;
    let hill = from_demo_station(diagonal, -diagonal);
    let ridge = from_demo_station(0.0, SITE_RIDGE_KM);
    let depot = from_demo_station(-SITE_RX_KM, SITE_RX_KM);
    vec![
        json!([
            TONE_HZ,
            16000,
            "16K0F1D",
            "T",
            5,
            "W",
            "0000001",
            "Example Hill",
            hill.0,
            hill.1,
            "Example Water Authority",
            "XX4EX"
        ]),
        json!([
            TONE_HZ,
            12500,
            "12K5A3E",
            "T",
            50,
            "W",
            "0000002",
            "Example Ridge",
            ridge.0,
            ridge.1,
            "Example Broadcasting",
            null
        ]),
        json!([
            TONE_HZ,
            16000,
            "16K0F1D",
            "R",
            null,
            "W",
            "0000003",
            "Example Ridge",
            depot.0,
            depot.1,
            "Example Water Authority",
            null
        ]),
        json!([
            TONE_HZ - PAIRED_OFFSET_HZ,
            16000,
            "16K0F1D",
            "R",
            null,
            "W",
            "0000001",
            "Example Hill",
            hill.0,
            hill.1,
            "Example Water Authority",
            null
        ]),
    ]
}

/// The register stub on a thread of its own: [`fake_register_rows`] plus a band plan segment
/// of [`PLAN_SERVICES`] [`PLAN_HALF_SPAN_HZ`] either side of the tone (the stub's own segment
/// lies elsewhere); its URL. It serves as long as the test process lives.
fn serve_register() -> String {
    let fixture = acma_stub::Fixture::from_rows(&fake_register_rows());
    fixture.sql(&format!(
        "INSERT INTO spectrum_allocations VALUES ({}, {}, 'MHz', 1, '{PLAN_SERVICES}', '[]', '')",
        TONE_HZ - PLAN_HALF_SPAN_HZ,
        TONE_HZ + PLAN_HALF_SPAN_HZ,
    ));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("register stub runtime");
        rt.block_on(async move {
            let (url, _stub) = acma_stub::serve_fixture(fixture, Mode::Normal).await;
            tx.send(url).expect("hand the stub's url over");
            std::future::pending::<()>().await;
        });
    });
    rx.recv().expect("the register stub starts")
}

/// `station_set` the demo station on the node at `url`.
fn set_demo_station(url: &str) {
    let (lat, lon, alt_m) = DEMO_STATION;
    let op = serde_json::json!({"op": "station_set", "lat": lat, "lon": lon, "alt_m": alt_m,
                                "region": "AU", "antennas": null});
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime for station_set");
    let client = zeta_client::NodeClient::new(url, SECRET).expect("a node client");
    let answer = rt
        .block_on(client.apply_value(op))
        .expect("the node answers");
    assert!(answer.is_ok(), "station_set refused: {answer:?}");
}

/// What `fake_lines` prints for a `fake_pos` job: one sonde moving from -27.40,153.10 to
/// -27.41,153.11.
const FAKE_POS_LINES: &str = "{\"id\":\"S1\",\"lat\":-27.40,\"lon\":153.10,\"alt\":1000}\n\
{\"id\":\"S1\",\"lat\":-27.41,\"lon\":153.11,\"alt\":1200}";

/// `fake_lines` prints its lines after this many input bytes: 2 s of the 48 kHz cs16 IQ, so
/// the page has subscribed to the job's events by then.
const FAKE_POS_AFTER_BYTES: &str = "384000";

/// A `fake_lines` row shaped as [`fake_pos_row`], so no sweep tries it, printing the lines of
/// `lines_file` (`$FAKE_LINES` is node-wide, so two rows differ by this).
fn fake_subject_row(
    id: &str,
    lines_file: &Path,
    event: serde_json::Value,
    position: serde_json::Value,
    subject: serde_json::Value,
) -> serde_json::Value {
    let mut row = fake_pos_row();
    row["id"] = id.into();
    row["name"] = format!("{id} (UI tests)").into();
    row["protocol"] = id.into();
    row["decoder"]["args"] = serde_json::json!(["--lines-file", lines_file.to_str().unwrap()]);
    row["event"] = event;
    row["position"] = position;
    row["subject"] = subject;
    row
}

/// `fake_subjects`: three aircraft in separate messages as dump1090 sends them, every field in
/// every line, `null` when the message does not carry it. 7C0001 comes last, so it is the last
/// heard, and carries everything; 7C0003's callsign is markup, which must stay text.
fn fake_subjects_lines() -> String {
    let line =
        |icao: &str, callsign: &str, alt: &str, kt: &str, track: &str, lat: &str, lon: &str| {
            format!(
                "{{\"icao\":\"{icao}\",\"callsign\":{callsign},\"altitude_ft\":{alt},\
             \"ground_speed_kt\":{kt},\"track_deg\":{track},\"lat\":{lat},\"lon\":{lon}}}"
            )
        };
    let n = "null";
    [
        line("7C0002", "\"VOZ2\"", n, n, n, n, n),
        line("7C0002", n, "0", n, n, "-27.30", "153.20"),
        line("7C0003", "\"<b>JST3</b>\"", n, n, n, n, n),
        line("7C0001", "\"QFA1\"", n, n, n, n, n),
        line("7C0001", n, "21000", n, n, n, n),
        line("7C0001", n, n, n, n, "-27.40", "153.10"),
        line("7C0001", n, "21000", n, n, "-27.41", "153.11"),
        line("7C0001", n, n, "421", "245", n, n),
    ]
    .join("\n")
}

/// `fake_fold`'s lines: sonde S1 twice, S2 three times.
const FAKE_FOLD_LINES: &str = "{\"id\":\"S1\",\"alt\":1000}\n{\"id\":\"S2\",\"alt\":2000}\n\
{\"id\":\"S1\",\"alt\":1100}\n{\"id\":\"S2\",\"alt\":2100}\n{\"id\":\"S2\",\"alt\":2200}";

/// `fake_acars`'s lines: VH-ZET twice, VH-ABC once.
const FAKE_ACARS_LINES: &str = "{\"reg\":\"VH-ZET\",\"flight\":\"ZET1\",\"label\":\"H1\",\"text\":\"one\"}\n\
{\"reg\":\"VH-ABC\",\"flight\":\"ABC1\",\"label\":\"Q0\",\"text\":\"link test\"}\n\
{\"reg\":\"VH-ZET\",\"flight\":\"ZET1\",\"label\":\"H1\",\"text\":\"two\"}";

/// `fake_vdl2`'s lines: 7C0000 (`reg` VH-ZET, so one aircraft with `fake_acars`'s VH-ZET)
/// twice, 7C0001 with no `reg` once, each addressed (`dst`) to the ground station 1A2B3C, and
/// 1A2B3C's uplink to VH-ZET (`dst` 7C0000) once (its `reg` the uplink's aircraft, kept apart
/// by `merge_skip`). So the row's `subject.station` tallies 1A2B3C heard once and addressed
/// three times.
const FAKE_VDL2_LINES: &str = "{\"icao\":\"7C0000\",\"addr_type\":\"Aircraft\",\"dst\":\"1A2B3C\",\"reg\":\"VH-ZET\",\"flight\":\"ZET1\",\"text\":\"alpha\"}\n\
{\"icao\":\"7C0001\",\"addr_type\":\"Aircraft\",\"dst\":\"1A2B3C\",\"reg\":null,\"flight\":\"QFA9\",\"text\":\"gamma\"}\n\
{\"icao\":\"7C0000\",\"addr_type\":\"Aircraft\",\"dst\":\"1A2B3C\",\"reg\":\"VH-ZET\",\"flight\":\"ZET1\",\"text\":\"beta\"}\n\
{\"icao\":\"1A2B3C\",\"addr_type\":\"Ground station\",\"dst\":\"7C0000\",\"reg\":\"VH-ZET\",\"flight\":null,\"text\":\"uplink\"}";

/// What `fake_pair`'s own program prints (plan 43): PAIR1 at the demo station, with `name`
/// (which `alt` gives differently), `own_only` (which `alt` lacks) and `level` 1.
const FAKE_PAIR_OWN_LINES: &str = "{\"id\":\"PAIR1\",\"name\":\"Alpha\",\"own_only\":\"x\",\"level\":1,\
\"lat\":-27.3842,\"lon\":153.1175}";

/// What `alt` prints for a `fake_pair` job: PAIR1 again, `name` differing, `alt_only` (which
/// the row's own lacks) and `level` 2.
const FAKE_PAIR_ALT_LINES: &str = "{\"id\":\"PAIR1\",\"name\":\"Alfa\",\"alt_only\":\"y\",\"level\":2,\
\"lat\":-27.3842,\"lon\":153.1175}";

/// `fake_pair`'s programs print their line again every second of the 48 kHz cs16 IQ, so
/// either handler can be heard first and each goes on being heard.
const FAKE_PAIR_REPEAT_BYTES: &str = "192000";

/// A modes directory under `dir` holding the fake rows and their lines files; its path.
fn fake_modes(dir: &Path) -> PathBuf {
    use serde_json::json;
    let modes = dir.join("modes");
    std::fs::create_dir_all(&modes).expect("create modes dir");
    let subjects_file = dir.join("fake_subjects.lines");
    std::fs::write(&subjects_file, fake_subjects_lines()).expect("write fake_subjects.lines");
    let fold_file = dir.join("fake_fold.lines");
    std::fs::write(&fold_file, FAKE_FOLD_LINES).expect("write fake_fold.lines");
    let acars_file = dir.join("fake_acars.lines");
    std::fs::write(&acars_file, FAKE_ACARS_LINES).expect("write fake_acars.lines");
    let vdl2_file = dir.join("fake_vdl2.lines");
    std::fs::write(&vdl2_file, FAKE_VDL2_LINES).expect("write fake_vdl2.lines");
    let pair_file = dir.join("fake_pair.lines");
    std::fs::write(&pair_file, FAKE_PAIR_OWN_LINES).expect("write fake_pair.lines");
    let number = json!({"type": ["number", "null"]});
    let text = json!({"type": ["string", "null"]});
    // Plan 43: one subject two handlers give (`alt`'s entry in `fake_handlers`), each with a
    // field the other lacks, so both lines are valid by one schema.
    let mut pair = fake_subject_row(
        "fake_pair",
        &pair_file,
        json!({
            "schema": {"type": "object", "properties": {
                "id": {"type": "string"},
                "name": text,
                "own_only": text,
                "alt_only": text,
                "level": number,
                "lat": number,
                "lon": number,
            }},
            "summary": "{id} {name?} {level?}",
        }),
        json!({"lat": "lat", "lon": "lon"}),
        json!({
            "key": "id",
            "name": "pairs",
            "waterfall": "summary",
            "columns": [
                {"field": "name", "label": "Name", "unit": null},
                {"field": "own_only", "label": "Own only", "unit": null},
                {"field": "alt_only", "label": "Alt only", "unit": null},
                {"field": "level", "label": "Level", "unit": null},
            ],
            "heading": null,
            "label": null,
        }),
    );
    pair["decoder"]["args"] = json!([
        "--lines-file",
        pair_file.to_str().unwrap(),
        "--repeat-bytes",
        FAKE_PAIR_REPEAT_BYTES
    ]);
    let rows = [
        fake_pos_row(),
        fake_subject_row(
            "fake_subjects",
            &subjects_file,
            json!({
                "schema": {"type": "object", "properties": {
                    "icao": {"type": "string"},
                    "callsign": text,
                    "altitude_ft": number,
                    "ground_speed_kt": number,
                    "track_deg": number,
                    "lat": number,
                    "lon": number,
                }},
                "summary": "{icao} {callsign?} {altitude_ft?} {lat?},{lon?}",
            }),
            json!({"lat": "lat", "lon": "lon", "alt_m": "altitude_ft", "alt_unit": "ft"}),
            json!({
                "key": "icao",
                "name": "aircraft",
                "waterfall": "summary",
                "columns": [
                    {"field": "callsign", "label": "Callsign", "unit": null},
                    {"field": "altitude_ft", "label": "Altitude", "unit": "ft"},
                    {"field": "ground_speed_kt", "label": "Speed", "unit": "kt"},
                    {"field": "track_deg", "label": "Track", "unit": "deg"},
                ],
                "heading": "track_deg",
                "label": "callsign",
            }),
        ),
        fake_subject_row(
            "fake_fold",
            &fold_file,
            json!({
                "schema": {"type": "object", "properties": {
                    "id": {"type": "string"},
                    "alt": number,
                }},
                "summary": "{id} {alt?:.0} m",
            }),
            serde_json::Value::Null,
            json!({
                "key": "id",
                "name": "sondes",
                "waterfall": "fold",
                "columns": [{"field": "alt", "label": "Altitude", "unit": "m"}],
                "heading": null,
                "label": null,
            }),
        ),
        // Two links to the same aircraft, one table on the page by `reg` (plan 30 spec 4.8).
        fake_subject_row(
            "fake_acars",
            &acars_file,
            json!({
                "schema": {"type": "object", "properties": {
                    "reg": {"type": "string"},
                    "flight": text,
                    "label": text,
                    "text": text,
                }},
                "summary": "{reg} {label?}: {text?}",
            }),
            serde_json::Value::Null,
            json!({
                "key": "reg",
                "name": "aircraft",
                "waterfall": "summary",
                "columns": [
                    {"field": "flight", "label": "Flight", "unit": null},
                    {"field": "label", "label": "Label", "unit": null},
                    {"field": "text", "label": "Text", "unit": null},
                ],
                "heading": null,
                "label": "flight",
                "merge": ["reg"],
            }),
        ),
        fake_subject_row(
            "fake_vdl2",
            &vdl2_file,
            json!({
                "schema": {"type": "object", "properties": {
                    "icao": {"type": "string"},
                    "addr_type": text,
                    "dst": text,
                    "reg": text,
                    "flight": text,
                    "text": text,
                }},
                "summary": "{icao} {reg?} {text?}",
            }),
            serde_json::Value::Null,
            json!({
                "key": "icao",
                "name": "aircraft",
                "waterfall": "summary",
                "columns": [
                    {"field": "reg", "label": "Reg", "unit": null},
                    {"field": "flight", "label": "Flight", "unit": null},
                    {"field": "text", "label": "Text", "unit": null},
                    {"field": "addr_type", "label": "Type", "unit": null},
                ],
                "heading": null,
                "label": "flight",
                "merge": ["reg", "icao"],
                "merge_skip": {"addr_type": "Ground station"},
                // Plan 35: the ground station's own frames, and those addressed to it, light
                // the register's sites as heard.
                "station": {"when": {"addr_type": "Ground station"}, "key": "icao",
                            "addressed": "dst"},
            }),
        ),
        pair,
        fake_pictures_row(),
    ];
    for row in rows {
        let file = format!("{}.json", row["id"].as_str().unwrap());
        let text = serde_json::to_string_pretty(&row).unwrap();
        std::fs::write(modes.join(file), text).expect("write a fake row");
    }
    modes
}

/// What `alt` prints for an `aprs_decode` job: one station, shaped as the row's events.
const ALT_APRS_LINES: &str =
    "{\"src\":\"N0CALL\",\"dst\":\"APRS\",\"path\":[],\"info\":\">alt handler\"}";

/// What `alt` prints for a `ble_decode` job: two devices, shaped as the row's events (plan 47:
/// the row has no decoder of its own, so `alt` is its only handler on the suite's node).
const ALT_BLE_LINES: &str = "\
    {\"protocol\":\"ble\",\"mac\":\"a1b2c3d4e5f6\",\"name\":\"Probe\",\"rssi_db\":-40}\n\
    {\"protocol\":\"ble\",\"mac\":\"0a1b2c3d4e5f\",\"name\":null,\"rssi_db\":-52}";

/// A handlers directory under `dir` holding `alt` and `quiet`, both zeta-ext's `fake_lines`
/// (pinned with `ZETA_HANDLER_FAKE_LINES`) on the channel's IQ; its path.
/// - `alt` is a second handler of `aprs_decode`, printing [`ALT_APRS_LINES`] 2 s into a job,
///   with no `packets` output, so the mode's `outputs` (the union) list `packet` while a job
///   run by `alt` gives none; and of `fake_pair`, printing [`FAKE_PAIR_ALT_LINES`] 2 s in and
///   every second after; and of `ble_decode`, printing [`ALT_BLE_LINES`] once, on the
///   channel at 2 MHz.
/// - `quiet` is a third handler of `fake_pair` whose lines file is empty: it never prints, a
///   silent sibling (plan 43).
/// - `ts_fake` is a stand-in multiplex (plan 50): OnAir's `dvbt_decode` entry run by
///   zeta-ext's `fake_ts` (pinned with `ZETA_HANDLER_FAKE_TS`), its arguments only
///   `--ts-port $ts_port` and its input at 8 MHz (the `video` source's rate, so the channel
///   reaches it unresampled), which drops its IQ, prints OnAir's `locked` line and serves
///   `modes/fixtures/tv-test.ts` in a loop on the transport output at the file's own rate,
///   its time running on across the loops. A job names it (`handler: ts_fake`).
/// - `ts_fake_bursty` is `ts_fake` with `--burst-ms 1000`: the stream comes in bursts, a
///   second's worth at once (plan 50 task 4).
/// - `ts_fake_stepping` is `ts_fake` with `--loop-step`: its timestamps step back at each
///   loop, as a receiver's relock or a wrap would make them, so the node restarts there.
/// - `slow.json` is an operator's `av` file with the picture row `slow`: `x264`'s, held to a
///   third of real time (`realtime=speed=0.3`), so a service on it falls behind (plan 50).
fn fake_handlers(dir: &Path) -> PathBuf {
    let handlers = dir.join("handlers");
    std::fs::create_dir_all(&handlers).expect("create handlers dir");
    let lines = dir.join("alt_aprs.lines");
    std::fs::write(&lines, ALT_APRS_LINES).expect("write alt_aprs.lines");
    let pair = dir.join("alt_pair.lines");
    std::fs::write(&pair, FAKE_PAIR_ALT_LINES).expect("write alt_pair.lines");
    let ble = dir.join("alt_ble.lines");
    std::fs::write(&ble, ALT_BLE_LINES).expect("write alt_ble.lines");
    let silent = dir.join("quiet_pair.lines");
    std::fs::write(&silent, "").expect("write quiet_pair.lines");
    let input =
        serde_json::json!({"stream": "iq", "format": "cs16", "rate_hz": 48000, "via": "stdin"});
    let output = serde_json::json!({"via": "stdout", "port": null, "parser": "json_lines"});
    let files = [
        serde_json::json!({
            "id": "alt",
            "name": "Alt lines (UI tests)",
            "programs": ["fake_lines"],
            "install": {"url": "https://example.invalid/alt"},
            "modes": {
                "aprs_decode": {
                    "args": ["--lines-file", lines.to_str().unwrap()],
                    "input": input,
                    "output": output,
                },
                "fake_pair": {
                    "args": ["--lines-file", pair.to_str().unwrap(),
                             "--repeat-bytes", FAKE_PAIR_REPEAT_BYTES],
                    "input": input,
                    "output": output,
                },
                "ble_decode": {
                    "args": ["--lines-file", ble.to_str().unwrap()],
                    "input": {"stream": "iq", "format": "cs16", "rate_hz": 2_000_000,
                              "via": "stdin"},
                    "output": output,
                }
            }
        }),
        serde_json::json!({
            "id": "quiet",
            "name": "Quiet lines (UI tests)",
            "programs": ["fake_lines"],
            "install": {"url": "https://example.invalid/quiet"},
            "modes": {
                "fake_pair": {
                    "args": ["--lines-file", silent.to_str().unwrap()],
                    "input": input,
                    "output": output,
                }
            }
        }),
    ];
    for file in files {
        let text = serde_json::to_string_pretty(&file).unwrap();
        let name = format!("{}.json", file["id"].as_str().unwrap());
        std::fs::write(handlers.join(&name), text).unwrap_or_else(|e| panic!("write {name}: {e}"));
    }
    // The embedded `onair` file serves many rows (APRS among them), which would add a third
    // handler to every scenario written for `builtin` and `alt`. An operator file replaces the
    // embedded one of its id: this one keeps only OnAir's ADS-B entry.
    let mut onair: serde_json::Value =
        serde_json::from_str(include_str!("../../../handlers/onair.json")).expect("onair.json");
    let mut dvbt = onair["modes"]["dvbt_decode"].clone();
    assert!(
        dvbt["transport"].is_object(),
        "onair.json's DVB-T entry has a transport"
    );
    dvbt["args"] = serde_json::json!(["--ts-port", "$ts_port"]);
    dvbt["input"]["rate_hz"] = serde_json::json!(8_000_000);
    let mut bursty = dvbt.clone();
    bursty["args"] = serde_json::json!(["--ts-port", "$ts_port", "--burst-ms", "1000"]);
    let mut stepping = dvbt.clone();
    stepping["args"] = serde_json::json!(["--ts-port", "$ts_port", "--loop-step"]);
    for (id, name, entry) in [
        ("ts_fake", "Stand-in multiplex (UI tests)", dvbt),
        (
            "ts_fake_bursty",
            "Bursty stand-in multiplex (UI tests)",
            bursty,
        ),
        (
            "ts_fake_stepping",
            "Stepping stand-in multiplex (UI tests)",
            stepping,
        ),
    ] {
        let file = serde_json::json!({
            "id": id,
            "name": name,
            "programs": ["fake_ts"],
            "install": {"url": format!("https://example.invalid/{id}")},
            "modes": {"dvbt_decode": entry}
        });
        std::fs::write(
            handlers.join(format!("{id}.json")),
            serde_json::to_string_pretty(&file).unwrap(),
        )
        .unwrap_or_else(|e| panic!("write {id}.json: {e}"));
    }
    // Plan 50: an operator's picture row `slow`, x264's held to a third of real time by
    // ffmpeg's `realtime` filter, so a service named on it falls behind on any host.
    let ffmpeg: serde_json::Value =
        serde_json::from_str(include_str!("../../../handlers/ffmpeg.json")).expect("ffmpeg.json");
    let mut slow = ffmpeg["pipelines"]
        .as_array()
        .expect("pipelines")
        .iter()
        .find(|r| r["name"] == "x264")
        .expect("the x264 row")
        .clone();
    slow["name"] = serde_json::json!("slow");
    slow["proven"] = serde_json::json!(false);
    slow["notes"] = serde_json::json!("x264 at a third of real time (UI tests).");
    slow["needs"]["filters"]
        .as_array_mut()
        .expect("needs.filters")
        .push(serde_json::json!("realtime"));
    let vf = slow["picture"]
        .as_array_mut()
        .expect("picture")
        .iter_mut()
        .skip_while(|a| *a != "-vf")
        .nth(1)
        .expect("-vf's chain");
    *vf = serde_json::json!(format!("{},realtime=speed=0.3", vf.as_str().unwrap()));
    let slow_file = serde_json::json!({
        "id": "slow", "name": "Slow rows (UI tests)", "kind": "av", "pipelines": [slow]
    });
    std::fs::write(
        handlers.join("slow.json"),
        serde_json::to_string_pretty(&slow_file).unwrap(),
    )
    .expect("write slow.json");
    onair["modes"]
        .as_object_mut()
        .expect("onair.json modes")
        .retain(|mode, _| mode == "adsb_decode");
    std::fs::write(
        handlers.join("onair.json"),
        serde_json::to_string_pretty(&onair).unwrap(),
    )
    .expect("write onair.json");
    handlers
}

/// A themes directory under `dir`: `fixture_theme`, an operator theme (accent `#ff00ff`, no
/// rail, a black-to-magenta ramp, no style.css), `fixture_dock_right` (the same, with
/// `layout.dock` right), `fixture_handlers` (the same, with `handlers` pinning `alt` to mark
/// slot 4), and a broken `console` override (an unknown
/// `footprints` key), which leaves the built-in console in force; its path.
fn fake_themes(dir: &Path) -> PathBuf {
    use serde_json::json;
    let themes = dir.join("themes");
    let fixture = json!({
        "id": "fixture_theme",
        "name": "Fixture",
        "description": "An operator theme for the e2e scenarios.",
        "color_scheme": "dark",
        "layout": {"rail": false, "ribbon_tilt_deg": 0},
        "tokens": {"--accent": "#ff00ff"},
        "ramp": [[0, [0, 0, 0]], [1, [255, 0, 255]]],
    });
    let mut broken = fixture.clone();
    broken["id"] = json!("console");
    broken["footprints"] = json!({"narrow": {"rail": false}});
    // Waterfall grounds the page has to normalise: a CSS colour that is neither #hex nor
    // comma rgb(), and one that is no colour at all.
    let mut hsl = fixture.clone();
    hsl["id"] = json!("hsl_bg");
    hsl["tokens"] = json!({"--wf-bg": "hsl(120 100% 25%)"});
    let mut bad = fixture.clone();
    bad["id"] = json!("bad_bg");
    bad["tokens"] = json!({"--wf-bg": "not-a-colour"});
    // An operator theme whose `layout.dock` docks the panes in the side column.
    let mut dock_right = fixture.clone();
    dock_right["id"] = json!("fixture_dock_right");
    dock_right["layout"] = json!({"rail": false, "ribbon_tilt_deg": 0, "dock": "right"});
    // An operator theme that pins the `alt` handler to mark slot 4 (plan 43).
    let mut handlers = fixture.clone();
    handlers["id"] = json!("fixture_handlers");
    handlers["handlers"] = json!({"alt": 4});
    for theme in [fixture, broken, hsl, bad, dock_right, handlers] {
        let folder = themes.join(theme["id"].as_str().unwrap());
        std::fs::create_dir_all(&folder).expect("create a theme folder");
        let text = serde_json::to_string_pretty(&theme).unwrap();
        std::fs::write(folder.join("theme.json"), text).expect("write a fake theme.json");
    }
    themes
}

/// A sets directory under `dir` holding `two_sources` (plan 31 spec 7.3): role `a` runs a
/// `measure` at the tone recording's centre, 20 kHz wide, and role `b` a `plan_start` of
/// `uhf_cb_au` channel 20 (`fm_demod`, 2500 Hz deviation), the `cb` fixture's channel; its
/// path.
fn fake_sets(dir: &Path) -> PathBuf {
    use serde_json::json;
    let sets = dir.join("sets");
    std::fs::create_dir_all(&sets).expect("create sets dir");
    let set = json!({
        "id": "two_sources",
        "name": "Two sources (UI tests)",
        "notes": "A measure on one radio and CB channel 20 on another.",
        "radios": {
            "a": {"note": "a radio holding the tone recording's centre"},
            "b": {"note": "a radio holding UHF CB channel 20"}
        },
        "members": [
            {"id": "m", "radio": "a", "op": "job_start", "kind": "measure",
             "center_hz": TONE_HZ, "bandwidth_hz": 20_000, "deviation_hz": null,
             "sideband": null},
            {"id": "cb20", "radio": "b", "op": "plan_start", "plan": "uhf_cb_au",
             "channels": [20], "kind": "fm_demod", "deviation_hz": 2500, "sideband": null,
             "attach": null, "language": null}
        ]
    });
    let text = serde_json::to_string_pretty(&set).unwrap();
    std::fs::write(sets.join("two_sources.json"), text).expect("write two_sources.json");
    sets
}

/// The fake model's scripts, in `zeta-fake-llm --scripts` form, keyed by a substring of the
/// request: a refused stop, a refused capture delete, a fan-out through `plan_start`, a
/// page-only `view_set`, a turn with reasoning and content, a `job_start` on `tone` (the
/// radio policy's probe, run with `cb` shown) and the box menu's question.
fn fake_llm_scripts() -> serde_json::Value {
    use serde_json::json;
    use zeta_agent::fake::{text_response, tool_call_response, tool_call_response_with};
    let plan_start = json!({
        "plan": "uhf_cb_au", "channels": [20, 59], "kind": "fm_demod", "source": "cb",
        "deviation_hz": null, "sideband": null, "attach": null, "language": null, "replace": [],
    });
    let tone_measure = json!({
        "kind": "measure", "source": "tone", "center_hz": 100_000_000, "bandwidth_hz": 12_500,
        "deviation_hz": null, "sideband": null, "elastic": false, "replace": [],
    });
    json!([
        {"match": "stop the measure", "replies": [
            tool_call_response(&[("job_stop", json!({"job": "01NOPE"}))]),
            text_response("I was not allowed to stop it.", "stop"),
        ]},
        {"match": "every CB channel", "replies": [
            tool_call_response(&[("source_list", json!({}))]),
            tool_call_response(&[("plan_start", plan_start)]),
            text_response("Started 2 channels.", "stop"),
        ]},
        {"match": "delete the capture", "replies": [
            tool_call_response(&[("capture_delete", json!({"capture": "01NOPE"}))]),
            text_response("I was not allowed to delete it.", "stop"),
        ]},
        {"match": "stop all jobs", "replies": [
            tool_call_response(&[("jobs_stop", json!({"source": null, "kind": null, "plan": null}))]),
            text_response("Stopped them.", "stop"),
        ]},
        {"match": "switch to the plain theme", "replies": [
            tool_call_response(&[("view_set", json!({"key": "theme", "value": "plain"}))]),
            text_response("Switched to plain.", "stop"),
        ]},
        {"match": "think", "replies": [
            tool_call_response_with(
                &[("source_list", json!({}))],
                "Let me look.",
                Some("I should list the sources first."),
            ),
            text_response("one source", "stop"),
        ]},
        {"match": "radio fallback probe", "replies": [
            tool_call_response(&[("job_start", tone_measure)]),
            text_response("Started it on tone.", "stop"),
        ]},
        {"match": "what is it?", "replies": [
            text_response("A tone.", "stop"),
        ]},
    ])
}

/// Serves [`fake_llm_scripts`] on a free loopback port for the rest of the test, as
/// `zeta-fake-llm` does (`serve_by_request` on a thread of its own: cargo defines
/// `CARGO_BIN_EXE_zeta-fake-llm` only for zeta-agent's own tests, which spawn the binary);
/// its `http://127.0.0.1:PORT`.
fn start_fake_llm() -> String {
    let scripts = fake_llm_scripts()
        .as_array()
        .expect("scripts are an array")
        .iter()
        .map(|s| {
            let replies = s["replies"].as_array().unwrap().iter();
            let key = s["match"].as_str().unwrap().to_string();
            (key, replies.map(|r| (200, r.clone())).collect())
        })
        .collect();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind the fake model");
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("fake model runtime");
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let _ = zeta_agent::fake::serve_by_request(listener, scripts).await;
        });
    });
    url
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("repo root above crates/zeta")
        .to_path_buf()
}

/// The fake Kiwi's carriers: made-up test frequencies spread over its 0-30 MHz, of
/// different widths and levels, so a picture of the waterfall shows where the view is.
const KIWI_CARRIERS: [FakeCarrier; 4] = [
    FakeCarrier {
        hz: 4_321_000,
        width_hz: 5_000,
        db: -50,
    },
    FakeCarrier {
        hz: 11_111_000,
        width_hz: 3_000,
        db: -45,
    },
    FakeCarrier {
        hz: 17_777_000,
        width_hz: 10_000,
        db: -55,
    },
    FakeCarrier {
        hz: 23_456_000,
        width_hz: 2_000,
        db: -40,
    },
];
/// The fake Kiwi's frame interval: the live one's 23 waterfall frames a second.
const KIWI_FRAME_MS: u64 = 43;

/// A fake KiwiSDR on 127.0.0.1 serving `SND` and `W/F` (frames following the view last
/// asked, [`KIWI_CARRIERS`] drawn in them), on a runtime of its own (the test is sync).
fn start_fake_kiwi() -> (tokio::runtime::Runtime, FakeKiwi) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("fake kiwi runtime");
    let fake = rt.block_on(FakeKiwi::start(FakeScript {
        frame_interval_ms: KIWI_FRAME_MS,
        wf: FakeWf {
            carriers: KIWI_CARRIERS.to_vec(),
            ..FakeWf::default()
        },
        ..FakeScript::default()
    }));
    (rt, fake)
}

/// One shard's nodes (see the module docs) and what keeps them up: ui.py runs against them.
struct Nodes {
    serve: ServeProc,
    nostt: ServeProc,
    llm: ServeProc,
    shortring: ServeProc,
    rebuild_meta: PathBuf,
    _voiced: FakeDaemon,
    dirs: Vec<tempfile::TempDir>,
    // Dropped before its runtime: the fake's task is aborted on it.
    _kiwi: FakeKiwi,
    _kiwi_rt: tokio::runtime::Runtime,
}

impl Nodes {
    fn start() -> Nodes {
        let dir = tempfile::tempdir().unwrap();
        // A positioned packet (Brisbane Airport), so the station lands on the map.
        let iq = zeta_dsp::fixtures::aprs_packet_iq(
            "VK3ABC",
            "APRS",
            "!2723.05S/15307.05E>ZetaSDR",
            48_000,
            0.0,
        );
        let meta = zeta_dsp::fixtures::write_fixture(dir.path(), "aprs", &iq, 48_000, 144_800_000);
        let aprs = format!("aprs={}", meta.display());
        // A fixture for the node the rebuild scenario starts and restarts by itself.
        let rebuild_meta =
            zeta_dsp::fixtures::write_fixture(dir.path(), "rebuild", &iq, 48_000, 144_800_000);
        let audio =
            zeta_dsp::fixtures::tone(WFM_AUDIO_RATE, 2 * WFM_AUDIO_RATE as usize, 1_000.0, 0.9);
        let iq =
            zeta_dsp::fixtures::wfm_modulate(&audio, WFM_AUDIO_RATE, WFM_RATE, 75_000.0, 0.0, true);
        let meta = zeta_dsp::fixtures::write_fixture(dir.path(), "wfm", &iq, WFM_RATE, 104_900_000);
        let wfm = format!("wfm={}", meta.display());
        let iq =
            zeta_dsp::fixtures::pocsag_packet_iq(1_234_567, 3, "HELLO ZETA", 1200, 48_000, 0.0);
        let meta =
            zeta_dsp::fixtures::write_fixture(dir.path(), "pocsag", &iq, 48_000, 148_637_500);
        let pocsag = format!("pocsag={}", meta.display());
        let speech = format!("speech={}", speech_fixture(dir.path()).display());
        // The tone recording played as a radio tunable over 200-300 MHz (well away from `tone`, so
        // the page's automatic scans around `tone` never pick it), and as one tunable over
        // 50-150 MHz (the scanner).
        let retune = format!(
            "retune={},tune_min_hz=200000000,tune_max_hz=300000000",
            tone_at(dir.path(), "retune", 250_000_000).display()
        );
        let scanner = format!(
            "scanner={},tune_min_hz=50000000,tune_max_hz=150000000",
            zeta_source_file::fixtures::write_tone(dir.path()).display()
        );
        // The tone recording labelled at 476.9 MHz, channel 20 of the node's CB plan.
        let cb = format!("cb={}", tone_at(dir.path(), "cb", 476_900_000).display());
        // Noise only, at 20 MHz: a fitted demodulator finds no signal there.
        let quiet = format!("quiet={}", quiet_fixture(dir.path()).display());
        // Framed 2-FSK at 433.92 MHz: the Bits pane's stream, hypotheses and sync hits.
        let fsk = format!("fsk={}", fsk_fixture(dir.path()).display());
        // A DMR repeater with a call on each slot: the job row's stream picker.
        let dmr = format!("dmr={}", dmr_fixture(dir.path()).display());
        // Voice on CB channel 20 (+700 Hz), keyed on 2 s and off 2 s: the box menu's choice.
        let cbvoice = format!("cbvoice={}", cbvoice_fixture(dir.path()).display());
        // A broadcast station with RDS: the box menu's choice of wfm_demod with its rider.
        let rds = format!("rds={}", rds_fixture(dir.path()).display());
        // Two sources carry the same analog video recording (the video scenarios).
        let video_meta = video_fixture(dir.path());
        let video = format!("video={}", video_meta.display());
        let video2 = format!("video2={}", video_meta.display());
        // The same recording labelled at 2426 MHz, in the 2.4 GHz ISM band (Bluetooth LE's
        // advertising channel 38): the Decode entries of the rows OnAir alone decodes.
        let ism = format!(
            "ism={}",
            relabel(&video_meta, "ism", 2_426_000_000).display()
        );
        let sock_dir = socket_dir();
        let sock = sock_dir.path().join("voiced.sock");
        let _voiced = fake_voiced(&sock);
        let sock = sock.to_str().expect("socket path is UTF-8");
        let modes = fake_modes(dir.path());
        let modes = modes.to_str().expect("modes path is UTF-8");
        let handlers = fake_handlers(dir.path());
        let handlers = handlers.to_str().expect("handlers path is UTF-8");
        let themes = fake_themes(dir.path());
        let themes = themes.to_str().expect("themes path is UTF-8");
        let sets = fake_sets(dir.path());
        let sets = sets.to_str().expect("sets path is UTF-8");
        let fake_lines = repo_root().join("crates/zeta-ext/tests/fake_lines");
        let fake_lines = fake_lines.to_str().expect("fake_lines path is UTF-8");
        let fake_ts = repo_root().join("crates/zeta-ext/tests/fake_ts");
        let fake_ts = fake_ts.to_str().expect("fake_ts path is UTF-8");
        let fake_artefacts = repo_root().join("crates/zeta-ext/tests/fake_artefacts");
        let fake_artefacts = fake_artefacts
            .to_str()
            .expect("fake_artefacts path is UTF-8");
        // adsb_decode's program pinned to the test stand-in, so the mode is ready whether or
        // not the host has dump1090 (a CI runner has none; the ADS-B width scenario needs it).
        let fake_dump1090 = repo_root().join("crates/zeta-ext/tests/fake_dump1090");
        let fake_dump1090 = fake_dump1090.to_str().expect("fake_dump1090 path is UTF-8");
        let register = serve_register();
        let (kiwi_rt, kiwi) = start_fake_kiwi();
        let kiwi_flag = format!("kiwi={}", kiwi.addr());
        let serve = ServeProc::start_full(
            dir.path(),
            SECRET,
            &[
                // `--av-no-trial` (the helper's) and jpeg first: a service's picture stays
                // on JPEG unless a scenario names its row.
                "--av-prefer",
                "jpeg",
                // No card is ever opened by a scenario: both families reserved (on a host
                // without them, an unmatched reservation, which still refuses a row that
                // cannot name its device, as `nvenc`).
                "--av-reserve",
                "nvidia",
                "--av-reserve",
                "amdgpu",
                "--knowledge-acma",
                &register,
                "--modes-dir",
                modes,
                "--handlers-dir",
                handlers,
                "--themes-dir",
                themes,
                "--sets-dir",
                sets,
                "--source-file",
                &aprs,
                "--source-file",
                &wfm,
                "--source-file",
                &pocsag,
                "--source-file",
                &speech,
                "--source-file",
                &retune,
                "--source-file",
                &scanner,
                "--source-file",
                &cb,
                "--source-file",
                &quiet,
                "--source-file",
                &fsk,
                "--source-file",
                &dmr,
                "--source-file",
                &cbvoice,
                "--source-file",
                &rds,
                "--source-file",
                &video,
                "--source-file",
                &video2,
                "--source-file",
                &ism,
                "--source-kiwi",
                &kiwi_flag,
            ],
            &["--stt-socket", sock],
            &[
                ("ZETA_HANDLER_FAKE_LINES", fake_lines),
                ("ZETA_HANDLER_FAKE_TS", fake_ts),
                ("ZETA_HANDLER_FAKE_ARTEFACTS", fake_artefacts),
                ("ZETA_HANDLER_DUMP1090", fake_dump1090),
                // OnAir stays unavailable whatever this host has installed, so the
                // scenarios see the same handlers everywhere.
                ("ZETA_HANDLER_ONAIR_RX", "/nonexistent/zeta-test/onair-rx"),
                ("ZETA_PLUGIN_ENV_FAKE_LINES", FAKE_POS_LINES),
                ("ZETA_PLUGIN_ENV_FAKE_AFTER_BYTES", FAKE_POS_AFTER_BYTES),
            ],
        );
        set_demo_station(&serve.url);
        // No speech daemon: XDG_RUNTIME_DIR points where no voiced.sock is, so no default applies.
        let nostt_dir = tempfile::tempdir().unwrap();
        let runtime = nostt_dir.path().to_str().expect("tempdir is UTF-8");
        let nostt_speech = format!("speech={}", speech_fixture(nostt_dir.path()).display());
        let nostt = ServeProc::start_env(
            nostt_dir.path(),
            SECRET,
            &["--source-file", &nostt_speech],
            &[("XDG_RUNTIME_DIR", runtime)],
        );
        // A fake model answering by request, behind a node with `tone` and `cb`.
        let llm_dir = tempfile::tempdir().unwrap();
        let fake_llm = start_fake_llm();
        let cb_llm = format!(
            "cb={}",
            tone_at(llm_dir.path(), "cb", 476_900_000).display()
        );
        let llm = ServeProc::start_full(
            llm_dir.path(),
            SECRET,
            &["--source-file", &cb_llm],
            &["--llm-url", &fake_llm, "--llm-model", "fake"],
            &[],
        );
        // A ring of a few seconds (a 1 MB budget), so a box outlives the buffer behind it.
        let short_dir = tempfile::tempdir().unwrap();
        let shortring =
            ServeProc::start_env(short_dir.path(), SECRET, &["--ring-budget-mb", "1"], &[]);
        Nodes {
            serve,
            nostt,
            llm,
            shortring,
            rebuild_meta,
            _voiced,
            dirs: vec![dir, sock_dir, nostt_dir, llm_dir, short_dir],
            _kiwi: kiwi,
            _kiwi_rt: kiwi_rt,
        }
    }

    /// The state directory of the main node.
    fn state_dir(&self) -> PathBuf {
        self.dirs[0].path().join("state")
    }

    /// ui.py against these nodes, `shard` (`<i>/<n>`) of the scenarios or, with `only`, those.
    fn run_ui(&self, shard: Option<&str>, only: Option<&std::ffi::OsStr>) -> Child {
        let mut cmd = Command::new("python3");
        cmd.arg("crates/zeta-ui/tests/e2e/ui.py")
            .args([&self.serve.url, SECRET]);
        if let Some(only) = only {
            cmd.arg(only);
        }
        if let Some(shard) = shard {
            cmd.env("ZETA_UI_SHARD", shard);
        }
        cmd.env("ZETA_UI_STATE_DIR", self.state_dir())
            .env("ZETA_UI_URL_NOSTT", &self.nostt.url)
            .env("ZETA_UI_URL_LLM", &self.llm.url)
            .env("ZETA_UI_URL_SHORTRING", &self.shortring.url)
            .env("ZETA_BIN", env!("CARGO_BIN_EXE_zeta"))
            .env("ZETA_UI_REBUILD_META", &self.rebuild_meta)
            .env("ZETA_UI_KIWI_CARRIERS", kiwi_carriers())
            // A shard killed at the deadline loses whatever a buffered stdout still held.
            .env("PYTHONUNBUFFERED", "1")
            .current_dir(repo_root())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("run ui.py")
    }
}

/// [`KIWI_CARRIERS`]' frequencies, comma-separated Hz (ui.py's `ZETA_UI_KIWI_CARRIERS`).
fn kiwi_carriers() -> String {
    KIWI_CARRIERS
        .iter()
        .map(|c| c.hz.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// The limit on each shard with `shards` of them: [`DEADLINE`] times [`SHARDS`] over `shards`,
/// and never under [`DEADLINE`].
fn shard_deadline(shards: usize) -> Duration {
    DEADLINE * SHARDS as u32 / shards.clamp(1, SHARDS) as u32
}

/// The wall-clock limit on each of `shards` shards: `ZETA_UI_DEADLINE_S`, else
/// [`shard_deadline`].
fn deadline(shards: usize) -> Duration {
    match std::env::var("ZETA_UI_DEADLINE_S") {
        Ok(s) => Duration::from_secs(s.parse().expect("ZETA_UI_DEADLINE_S is whole seconds")),
        Err(_) => shard_deadline(shards),
    }
}

#[test]
fn the_shard_deadline_grows_as_the_shards_get_fewer() {
    let secs = |n| shard_deadline(n).as_secs();
    assert_eq!(secs(5), 450);
    assert_eq!(secs(3), 750);
    assert_eq!(secs(1), 2250);
    assert_eq!(secs(8), 450, "never under the five-shard limit");
}

/// How many shards run at once: `ZETA_UI_SHARDS`, else [`SHARDS`]; 1 with `ZETA_UI_ONLY`.
fn shard_count(only: bool) -> usize {
    if only {
        return 1;
    }
    match std::env::var("ZETA_UI_SHARDS") {
        Ok(n) => n.parse().expect("ZETA_UI_SHARDS is a count"),
        Err(_) => SHARDS,
    }
}

#[test]
fn ui_scenarios_pass_in_headless_chromium() {
    if let Some(reason) = skip_reason() {
        println!("ui e2e skipped: {reason}");
        return;
    }
    let only = std::env::var_os("ZETA_UI_ONLY");
    let shards = shard_count(only.is_some());
    let limit = deadline(shards);
    let nodes: Vec<Nodes> = (0..shards).map(|_| Nodes::start()).collect();
    let started = Instant::now();
    let runs: Vec<_> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let shard = (shards > 1).then(|| format!("{i}/{shards}"));
            let child = n.run_ui(shard.as_deref(), only.as_deref());
            std::thread::spawn(move || {
                let at = Instant::now();
                (wait_with_deadline(child, limit), at.elapsed())
            })
        })
        .collect();
    let mut failed = Vec::new();
    for (i, run) in runs.into_iter().enumerate() {
        let ((status, stdout, stderr), took) = run.join().expect("ui.py waiter");
        // Each shard's own wall time, against the limit (SHARD_STARTS is cut from these).
        println!(
            "--- shard {i}/{shards} ({:.1} s)\n{stdout}",
            took.as_secs_f64()
        );
        match status {
            None => failed.push(format!(
                "shard {i}/{shards}: ui.py still running after {} s; killed\n--- stderr\n{stderr}",
                limit.as_secs()
            )),
            Some(status) if !status.success() => failed.push(format!(
                "shard {i}/{shards}: ui.py failed ({status}):\n--- stdout\n{stdout}\n--- stderr\n{stderr}"
            )),
            Some(_) => {}
        }
    }
    println!(
        "ui e2e: {shards} shard(s) in {:.1} s",
        started.elapsed().as_secs_f64()
    );
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    drop(nodes);
}
