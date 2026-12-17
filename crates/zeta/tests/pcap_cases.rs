//! A packet rider's `pcap` test cases through `zeta modes check`: each case runs on a
//! scratch node whose parent job's handler is this build's own `zeta pcap-replay` (the
//! path `CARGO_BIN_EXE_zeta` names, passed as `ZETA_BIN`), the row attached to it, and the
//! case's file held until the rider reads the parent's packet stream. An integration test
//! here, not the binary's unit tests, because only a test target is given the node binary.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

/// The node binary: the checker's parent handler runs it as `pcap-replay`.
const ZETA: &str = env!("CARGO_BIN_EXE_zeta");

/// `zeta --state-dir <dir>/state --modes-dir <dir>/modes modes check <id>`, with this
/// build's node named for the replayer and no developer shell's fixture directory.
fn check(dir: &Path, id: &str) -> std::process::Output {
    check_with(dir, id, &[])
}

/// [`check`] with `envs` set for the checker: the rider delay hook (`test-fake`) and the
/// rider's row it is keyed to.
fn check_with(dir: &Path, id: &str, envs: &[(&str, &str)]) -> std::process::Output {
    check_by(Path::new(ZETA), Some(ZETA), dir, id, envs)
}

/// [`check_with`], run by the node at `program`, with `ZETA_BIN` set to `replayer` or unset.
fn check_by(
    program: &Path,
    replayer: Option<&str>,
    dir: &Path,
    id: &str,
    envs: &[(&str, &str)],
) -> std::process::Output {
    std::fs::create_dir_all(dir.join("modes")).unwrap();
    let mut cmd = Command::new(program);
    match replayer {
        Some(p) => cmd.env("ZETA_BIN", p),
        None => cmd.env_remove("ZETA_BIN"),
    };
    cmd.env_remove("ZETA_FIXTURES_DIR")
        .env_remove("ZETA_NODE")
        .env_remove("ZETA_SECRET")
        .envs(envs.iter().copied())
        .env("XDG_CONFIG_HOME", common::no_xdg_config())
        .arg("--state-dir")
        .arg(dir.join("state"))
        .arg("--modes-dir")
        .arg(dir.join("modes"))
        .args(["modes", "check", id])
        .output()
        .unwrap()
}

fn stdout(out: &std::process::Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

/// `<dir>/modes/<id>.json`: a mode row with no decoder of its own, a scratch handler's
/// program the only one that can run it (a pcap case's parent).
fn pcap_parent(dir: &Path, id: &str) {
    let row = json!({
        "id": id,
        "name": "Pcap test parent",
        "family": "general",
        "band": {"bandwidth_hz": 12_500, "centers_hz": [], "min_hz": null},
        "modulation": [],
        "label": "PCAP",
        "protocol": "none",
        "decoder": Value::Null,
        "event": {"schema": {"type": "object", "properties": {}}, "summary": "line"},
        "identify": {"proof": "event", "min_events": 1, "dwell_ms": 1000,
            "min_span_ms": 1000, "quick": Value::Null},
        "catalogue": [],
        "test": Value::Null
    });
    write_row(dir, id, &row);
}

/// `<dir>/modes/<id>.json`: a row that rides the packets of `with`, the `echo` parser
/// (`test-fake`), its `test` the pcap `cases`.
fn pcap_rider(dir: &Path, id: &str, with: &[&str], cases: Value) {
    let row = json!({
        "id": id,
        "name": "Pcap test rider",
        "family": "general",
        "band": {"bandwidth_hz": 12_500, "centers_hz": [], "min_hz": null},
        "modulation": [],
        "label": "ECHO",
        "protocol": "echo",
        "decoder": {"kind": "packets", "parser": "echo"},
        "rides": {"with": with, "stream": "packet"},
        "event": {
            "schema": {"type": "object", "properties": {
                "protocol": {"type": "string"},
                "link_type": {"type": "integer"},
                "length_bytes": {"type": "integer"}
            }},
            "summary": "{link_type} {length_bytes} B"
        },
        "identify": {"proof": "event", "min_events": 1, "dwell_ms": 1000,
            "min_span_ms": 1000, "quick": Value::Null},
        "catalogue": [],
        "test": cases
    });
    write_row(dir, id, &row);
}

fn write_row(dir: &Path, id: &str, row: &Value) {
    let modes = dir.join("modes");
    std::fs::create_dir_all(&modes).unwrap();
    std::fs::write(modes.join(format!("{id}.json")), row.to_string()).unwrap();
}

/// A classic pcap file of `link_type`, one record per packet.
fn classic_pcap(path: &Path, link_type: u16, packets: &[Vec<u8>]) {
    let mut f = Vec::new();
    f.extend_from_slice(&0xa1b2_c3d4u32.to_le_bytes());
    f.extend_from_slice(&2u16.to_le_bytes());
    f.extend_from_slice(&4u16.to_le_bytes());
    f.extend_from_slice(&0i32.to_le_bytes());
    f.extend_from_slice(&0u32.to_le_bytes());
    f.extend_from_slice(&262_144u32.to_le_bytes());
    f.extend_from_slice(&u32::from(link_type).to_le_bytes());
    for (i, p) in packets.iter().enumerate() {
        f.extend_from_slice(&(i as u32).to_le_bytes());
        f.extend_from_slice(&0u32.to_le_bytes());
        f.extend_from_slice(&(p.len() as u32).to_le_bytes());
        f.extend_from_slice(&(p.len() as u32).to_le_bytes());
        f.extend_from_slice(p);
    }
    std::fs::write(path, f).unwrap();
}

/// A one-section, one-interface pcapng file of `link_type`, one record per packet.
fn pcapng_file(path: &Path, link_type: u16, packets: &[Vec<u8>]) {
    let mut f = Vec::new();
    zeta_core::pcapng::header(&mut f, zeta_core::stream::LinkType::from_number(link_type));
    for (i, p) in packets.iter().enumerate() {
        zeta_core::pcapng::packet(&mut f, i as u64, p, "");
    }
    std::fs::write(path, f).unwrap();
}

/// A path under `dir` for a case's file.
fn fixture(dir: &Path, name: &str) -> PathBuf {
    let fixtures = dir.join("fixtures");
    std::fs::create_dir_all(&fixtures).unwrap();
    fixtures.join(name)
}

/// Two cases of two link types and two parents, one classic pcap and one pcapng, both
/// pass: the row reads `ok`.
#[test]
fn a_pcap_test_runs_its_cases_through_a_job_of_the_parent() {
    let dir = tempfile::tempdir().unwrap();
    pcap_parent(dir.path(), "pcap_parent_a");
    pcap_parent(dir.path(), "pcap_parent_b");
    let (a, b) = (
        fixture(dir.path(), "a.pcap"),
        fixture(dir.path(), "b.pcapng"),
    );
    classic_pcap(&a, 147, &[vec![1, 2, 3, 4]]);
    pcapng_file(&b, 105, &[vec![5, 6, 7]]);
    pcap_rider(
        dir.path(),
        "pcap_ride",
        &["pcap_parent_a", "pcap_parent_b"],
        json!({"kind": "pcap", "cases": [
            {"path": a.display().to_string(), "link_type": 147,
             "parent": "pcap_parent_a",
             "expect": {"link_type": 147, "length_bytes": 4}, "within_ms": 5000},
            {"path": b.display().to_string(), "link_type": 105,
             "parent": "pcap_parent_b",
             "expect": {"link_type": 105, "length_bytes": 3}, "within_ms": 5000}
        ]}),
    );
    let out = check(dir.path(), "pcap_ride");
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.lines().any(|l| l == "pcap_ride: ok"), "{text}");
}

/// Two cases, the second's `expect` wrong: the row fails, naming the second case's file
/// (the first passed).
#[test]
fn a_pcap_case_that_fails_names_its_file() {
    let dir = tempfile::tempdir().unwrap();
    pcap_parent(dir.path(), "pcap_parent_a");
    let (a, b) = (fixture(dir.path(), "a.pcap"), fixture(dir.path(), "b.pcap"));
    classic_pcap(&a, 147, &[vec![1, 2, 3, 4]]);
    classic_pcap(&b, 147, &[vec![5, 6]]);
    pcap_rider(
        dir.path(),
        "pcap_ride",
        &["pcap_parent_a"],
        json!({"kind": "pcap", "cases": [
            {"path": a.display().to_string(), "link_type": 147,
             "parent": "pcap_parent_a",
             "expect": {"length_bytes": 4}, "within_ms": 2000},
            {"path": b.display().to_string(), "link_type": 147,
             "parent": "pcap_parent_a",
             "expect": {"length_bytes": 99}, "within_ms": 2000}
        ]}),
    );
    let out = check(dir.path(), "pcap_ride");
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    let line = text
        .lines()
        .find(|l| l.starts_with("pcap_ride: fail: "))
        .unwrap_or_else(|| panic!("no failure line in {text}"));
    let why = line.trim_start_matches("pcap_ride: fail: ");
    assert!(why.starts_with(&format!("{}: ", b.display())), "{why}");
    assert!(why.contains("length_bytes: expected 99"), "{why}");
    assert!(!why.contains(&a.display().to_string()), "{why}");
}

/// The case's file is held until the rider has attached, then paced past the packet bus's
/// 256 frames: 400 packets in one burst would lose the first ones, so the rider's first
/// event must be the file's first packet (length 1; no later packet is that short).
#[test]
fn a_pcap_case_holds_its_packets_past_the_bus_capacity_until_the_rider_attaches() {
    let dir = tempfile::tempdir().unwrap();
    pcap_parent(dir.path(), "pcap_parent_a");
    let a = fixture(dir.path(), "many.pcap");
    let packets: Vec<Vec<u8>> = (0..400usize)
        .map(|n| vec![0x55; if n == 0 { 1 } else { 2 + n % 200 }])
        .collect();
    classic_pcap(&a, 147, &packets);
    pcap_rider(
        dir.path(),
        "pcap_ride",
        &["pcap_parent_a"],
        json!({"kind": "pcap", "cases": [
            {"path": a.display().to_string(), "link_type": 147,
             "parent": "pcap_parent_a",
             "expect": {"link_type": 147, "length_bytes": 1}, "within_ms": 5000}
        ]}),
    );
    let out = check(dir.path(), "pcap_ride");
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.lines().any(|l| l == "pcap_ride: ok"), "{text}");
}

/// A rider whose first read is delayed past the packet bus's 256 frames skips the file's
/// first packets. Every run lags here, so the case fails with the skip count instead of
/// comparing a later packet: the event it gives has a length no expectation names.
#[test]
fn a_lagging_rider_fails_naming_the_packets_it_skipped() {
    let dir = tempfile::tempdir().unwrap();
    pcap_parent(dir.path(), "pcap_parent_a");
    let a = fixture(dir.path(), "lag.pcap");
    let packets: Vec<Vec<u8>> = (0..300usize)
        .map(|n| vec![0x55; if n == 0 { 1 } else { 2 + n % 200 }])
        .collect();
    classic_pcap(&a, 147, &packets);
    pcap_rider(
        dir.path(),
        "pcap_ride",
        &["pcap_parent_a"],
        json!({"kind": "pcap", "cases": [
            {"path": a.display().to_string(), "link_type": 147,
             "parent": "pcap_parent_a",
             "expect": {"link_type": 147, "length_bytes": 1}, "within_ms": 8000}
        ]}),
    );
    let out = check_with(
        dir.path(),
        "pcap_ride",
        &[
            ("ZETA_TEST_RIDER_DELAY_ROW", "pcap_ride"),
            ("ZETA_TEST_RIDER_DELAY_MS", "3500"),
        ],
    );
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    let line = text
        .lines()
        .find(|l| l.starts_with("pcap_ride: fail: "))
        .unwrap_or_else(|| panic!("no failure line in {text}"));
    let why = line.trim_start_matches("pcap_ride: fail: ");
    assert!(why.starts_with(&format!("{}: ", a.display())), "{why}");
    assert!(
        why.contains("the rider fell behind and skipped")
            && why.contains("packets: the check is not conclusive"),
        "{why}"
    );
    // The later packet's event was never compared.
    assert!(!why.contains("length_bytes: expected"), "{why}");
}

/// One run's delay is a stall of the check's own, not a property of the fixture: the case
/// runs again from a fresh scratch node, where the rider keeps up, and passes on the file's
/// first packet.
#[test]
fn a_lagging_rider_passes_on_a_retry_that_keeps_up() {
    let dir = tempfile::tempdir().unwrap();
    pcap_parent(dir.path(), "pcap_parent_a");
    let a = fixture(dir.path(), "lag-once.pcap");
    let packets: Vec<Vec<u8>> = (0..300usize)
        .map(|n| vec![0x55; if n == 0 { 1 } else { 2 + n % 200 }])
        .collect();
    classic_pcap(&a, 147, &packets);
    pcap_rider(
        dir.path(),
        "pcap_ride",
        &["pcap_parent_a"],
        json!({"kind": "pcap", "cases": [
            {"path": a.display().to_string(), "link_type": 147,
             "parent": "pcap_parent_a",
             "expect": {"link_type": 147, "length_bytes": 1}, "within_ms": 8000}
        ]}),
    );
    let out = check_with(
        dir.path(),
        "pcap_ride",
        &[
            ("ZETA_TEST_RIDER_DELAY_ROW", "pcap_ride"),
            ("ZETA_TEST_RIDER_DELAY_MS", "3500"),
            ("ZETA_TEST_RIDER_DELAY_RUNS", "1"),
        ],
    );
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    assert!(text.lines().any(|l| l == "pcap_ride: ok"), "{text}");
}

/// A deployed node's file has its own name, and an older `zeta` may lie beside it: the
/// check replays with the running executable, whatever it is called. Linked rather than
/// copied, so no other test's fork holds the new file open for writing as it starts.
#[cfg(unix)]
#[test]
fn a_renamed_node_replays_with_itself_and_not_a_zeta_beside_it() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    pcap_parent(dir.path(), "pcap_parent_a");
    let a = fixture(dir.path(), "a.pcap");
    classic_pcap(&a, 147, &[vec![1, 2, 3, 4]]);
    pcap_rider(
        dir.path(),
        "pcap_ride",
        &["pcap_parent_a"],
        json!({"kind": "pcap", "cases": [
            {"path": a.display().to_string(), "link_type": 147,
             "parent": "pcap_parent_a",
             "expect": {"length_bytes": 4}, "within_ms": 5000}
        ]}),
    );
    let bin = tempfile::tempdir_in(Path::new(ZETA).parent().unwrap()).unwrap();
    let renamed = bin.path().join("main-0000000-zeta");
    std::fs::hard_link(ZETA, &renamed).unwrap();
    let older = bin.path().join("zeta");
    std::fs::write(&older, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&older, std::fs::Permissions::from_mode(0o755)).unwrap();

    for with_older in [true, false] {
        if !with_older {
            std::fs::remove_file(&older).unwrap();
        }
        let out = check_by(&renamed, None, dir.path(), "pcap_ride", &[]);
        let text = stdout(&out);
        assert_eq!(
            out.status.code(),
            Some(0),
            "older beside: {with_older}: {text}"
        );
        assert!(text.lines().any(|l| l == "pcap_ride: ok"), "{text}");
    }
}
