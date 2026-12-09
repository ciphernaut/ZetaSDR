//! A relative run directory is checked under its absolute path: a working directory whose
//! name holds a quote refuses a program with files, because the path a file body would take
//! is the joined one. This file holds one test only, since it changes the working directory of
//! its process.

use std::path::Path;
use std::sync::Arc;

use serde_json::json;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use zeta_core::modes::{ModeRegistry, ModeState};
use zeta_core::stage::{Stage, StageContext, StageError, StageRegistry};
use zeta_core::stream::StreamBus;
use zeta_core::types::{Provenance, SourceId, Span, StreamKind, Timestamp};
use zeta_ext::{ExternalDecodeStage, ModesHandle};

#[tokio::test]
async fn a_relative_run_dir_is_checked_under_its_absolute_path() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("a\"b");
    std::fs::create_dir(&cwd).unwrap();
    let before = std::env::current_dir().unwrap();
    std::env::set_current_dir(&cwd).unwrap();

    let modes = dir.path().join("modes");
    std::fs::create_dir(&modes).unwrap();
    let program = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fake_files");
    let row = json!({
        "id": "fake_files",
        "name": "fake_files test row",
        "family": "general",
        "band": {"bandwidth_hz": 12500, "centers_hz": [], "min_hz": null},
        "modulation": [],
        "label": "FAKE_FILES",
        "protocol": "fake_files",
        "decoder": {
            "kind": "program",
            "programs": [program.display().to_string()],
            "args": ["--file", "$file.conf", "--out", "$out_dir"],
            "input": {"stream": "iq", "format": "cs8", "rate_hz": 48000, "via": "stdin"},
            "output": {"via": "stdout", "port": null, "parser": "json_lines"},
            "install": {"debian": "fake-dec", "url": "https://example.org/fake-dec"},
            "files": [{"name": "conf", "body": "x=1\n"}]
        },
        "event": {
            "schema": {"type": "object", "properties": {"text": {"type": "string"}, "n": {"type": "integer"}}},
            "summary": "{text} #{n}"
        },
        "identify": {"proof": "event", "min_events": 1, "dwell_ms": 1000, "min_span_ms": 1000, "quick": null},
        "catalogue": []
    });
    std::fs::write(modes.join("fake_files.json"), row.to_string()).unwrap();
    let mut stages = StageRegistry::new();
    zeta_dsp::register_all(&mut stages);
    stages.register(Arc::new(ExternalDecodeStage::deferred(
        ModesHandle::default(),
    )));
    let reg = Arc::new(ModeRegistry::load(&stages, Some(&modes)));
    assert_eq!(
        reg.get("fake_files").unwrap().state,
        ModeState::Ready,
        "{:?}",
        reg.get("fake_files").unwrap().reason
    );

    // No frame is sent: the refusal comes before the program's input is read.
    let stage = ExternalDecodeStage::new(reg).with_run_dir("run");
    let bus = Arc::new(StreamBus::new(64));
    let out = bus.register(
        StreamKind::Event,
        Provenance {
            source: SourceId("s".into()),
            job: None,
            channel: None,
            span: Span {
                start_ns: Timestamp(5),
                end_ns: Timestamp(9),
            },
        },
    );
    let (_tx, rx_in) = broadcast::channel(64);
    // Bounded: a regression that reads the input would wait for an end of stream that never
    // comes, since `_tx` holds the sender open.
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        stage.run(
            json!({"mode": "fake_files"}),
            vec![rx_in],
            vec![out],
            bus.clone(),
            CancellationToken::new(),
            StageContext::new(SourceId("s".into())),
        ),
    )
    .await;
    std::env::set_current_dir(&before).unwrap();

    match result {
        Err(_elapsed) => panic!("the stage waited for its input instead of refusing"),
        Ok(Err(StageError::Failed(m))) => {
            assert!(m.contains("cannot take"), "{m}");
            assert!(
                m.contains(r#"\""#),
                "the absolute path shows its quote: {m}"
            );
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    assert!(
        !cwd.join("run").exists(),
        "a directory was made under the refused path"
    );
}
