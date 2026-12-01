//! `zeta operating-guide`: the rendering lists every operation and the committed file matches it.

use assert_cmd::Command;
use serde_json::Value;

/// The `zeta` binary without `ZETA_NODE`/`ZETA_SECRET`, so `schema` is never sent remote.
fn zeta() -> Command {
    let mut cmd = Command::cargo_bin("zeta").unwrap();
    cmd.env_remove("ZETA_NODE").env_remove("ZETA_SECRET");
    cmd
}

#[test]
fn rendering_lists_every_op_variant() {
    let out = zeta()
        .args(["--json", "schema"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    let variants = v["value"]["op"]["oneOf"].as_array().unwrap();
    assert_eq!(variants.len(), 60);
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    for variant in variants {
        let name = variant["properties"]["op"]["const"].as_str().unwrap();
        assert!(
            md.contains(&format!("## {name}\n")),
            "missing section for {name}"
        );
    }
}

#[test]
fn committed_operating_guide_matches_rendering() {
    zeta()
        .args(["operating-guide", "--check"])
        .assert()
        .success();
}

#[test]
fn the_commands_older_name_still_runs_it() {
    zeta().args(["agents-md", "--check"]).assert().success();
}

#[test]
fn guide_covers_running_the_node_stages_and_descriptions() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    let running = md.find("## Running the node\n").expect("running section");
    let ops = md.find("## Operations\n").expect("operations section");
    assert!(running < ops);
    for needle in [
        "--state-dir",
        "--source-file",
        "zeta serve",
        "serve.lock",
        "## Stage kinds\n",
        "### passthrough\n",
        "writes the whole ring bandwidth over the span as a SigMF pair",
        "restarts a running job under the same id with the new graph",
        "`source list`",
        "`job list`",
        "`AU`",
        // An unreachable register is not an empty band (`knowledge_lookup`'s `status`).
        "no allocations at all, which says nothing about the band",
        // A param with a default is listed too, as optional.
        "- params.squelch: boolean (optional, default true)\n",
        "- params.squelch_db: integer or null (optional, default null)\n",
    ] {
        assert!(md.contains(needle), "guide lacks {needle:?}");
    }
}

#[test]
fn guide_lists_the_embedded_rows_notes() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    let at = |needle: &str| {
        md.find(needle)
            .unwrap_or_else(|| panic!("missing {needle:?}"))
    };
    let rows = at("## Mode rows\n");
    assert!(at("## Stage kinds\n") < rows && rows < at("## Field craft\n"));
    for id in ["rs41_decode", "dfm_decode", "m20_decode"] {
        assert!(
            md.contains(&format!("- `{id}`: ")),
            "no notes line for {id}"
        );
    }
}

#[test]
fn channel_plans_cli_line_is_the_real_command() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    let section = &md[md.find("## channel_plans\n").expect("section")..];
    let line = section
        .lines()
        .find(|l| l.starts_with("CLI: "))
        .expect("CLI line");
    assert!(line.starts_with("CLI: `zeta plans"), "{line}");
}

#[test]
fn plan_start_cli_line_is_the_real_command() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    assert!(
        md.contains("CLI: `zeta plan start --plan uhf_cb_au --kind fm_demod --source <id>"),
        "plan_start CLI line missing"
    );
    assert!(md.contains("never `job_stop`"), "rule missing");
    assert!(md.contains("use `plan_start`"), "rule missing");
}

#[test]
fn jobs_stop_cli_line_and_rule_are_in_the_guide() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    assert!(
        md.contains("CLI: `zeta jobs stop [--source ID] [--kind KIND] [--plan ID [--group ID]]`")
    );
    assert!(md.contains("use `jobs_stop`, never one `job_stop` per job"));
}

#[test]
fn mix_start_is_in_the_guide() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    for needle in [
        "CLI: `zeta mix start`",
        "\"op\":\"mix_start\",\"sources\":null",
        "### Listening to many channels",
        "attach it there only when asked",
        "### mix\n",
    ] {
        assert!(md.contains(needle), "missing {needle}");
    }
}

#[test]
fn the_guide_has_the_plan_rule_and_the_own_jobs_rule() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    assert!(md.contains("Plan ids come from `channel_plans`: read it before naming a plan. A band with no plan takes one `job_start` per measured station; never invent a plan."));
    assert!(md.contains("started it in this run"));
    assert!(md.contains("never `job_stop`"));
}

#[test]
fn knowledge_acma_is_in_the_running_section() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    for needle in [
        "--knowledge-acma URL[,reach_km=N]",
        "ZETA_KNOWLEDGE_ACMA",
        "`acma`",
        "`station set`",
    ] {
        assert!(md.contains(needle), "missing {needle}");
    }
    assert!(!md.contains("Neither has allocations"));
}

#[test]
fn station_set_is_in_the_guide() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    for needle in ["CLI: `zeta station set --lat", "\"op\":\"station_set\""] {
        assert!(md.contains(needle), "missing {needle}");
    }
}

#[test]
fn capture_ops_are_in_the_guide() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    for needle in [
        "CLI: `zeta capture list",
        "CLI: `zeta capture show --capture",
        "CLI: `zeta capture classify --capture",
        "CLI: `zeta capture delete --capture",
        "\"op\":\"capture_delete\"",
        "CLI: `zeta capture decode --capture <id> --kind aprs_decode [--handler ID] [--packets]`",
        "\"op\":\"capture_decode\"",
        "allow.delete_captures",
        "GET /captures/<id>.sigmf-meta",
        "newest first",
    ] {
        assert!(md.contains(needle), "missing {needle}");
    }
}

#[test]
fn packet_capture_ops_are_in_the_guide() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    for needle in [
        "CLI: `zeta packets list",
        "CLI: `zeta packets delete --capture",
        "\"op\":\"packets_delete\"",
        "GET /captures/<id>.pcapng",
        "rolls at 256 MiB",
        "downloadable while it is written",
        "packet capture does not resume: attach again",
    ] {
        assert!(md.contains(needle), "missing {needle}");
    }
}

#[test]
fn signature_ops_are_in_the_guide() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    for needle in [
        "CLI: `zeta signature list [--state S]`",
        "CLI: `zeta signature show --id <id>`",
        "CLI: `zeta signature propose --capture <id> [--name NAME] [--framing-file FILE]`",
        "CLI: `zeta signature accept --id <id> [--name NAME]`",
        "CLI: `zeta signature reject --id <id>`",
        "- id: string; an id from `signature list`",
        "a proposal is harmless: it waits for the operator",
        "`zeta ask --allow-signatures`; on the page, `allow signatures on`",
        "\"accept_signatures\": false",
    ] {
        assert!(md.contains(needle), "missing {needle}");
    }
}

#[test]
fn bursts_keep_flags_are_in_the_running_section() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    for needle in [
        "--bursts-keep-mb N",
        "ZETA_BURSTS_KEEP_MB",
        "--bursts-keep-days N",
        "ZETA_BURSTS_KEEP_DAYS",
    ] {
        assert!(md.contains(needle), "missing {needle}");
    }
}

#[test]
fn exploring_an_unknown_signal_is_in_the_guide() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    for needle in [
        "### Exploring an unknown signal",
        "on_unknown",
        "capture_classify",
        "register says",
        "legal line",
        "measured over the bursts",
    ] {
        assert!(md.contains(needle), "missing {needle}");
    }
}

#[test]
fn origin_lookup_is_in_the_guide() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    for needle in [
        "### origin_lookup",
        "CLI: `zeta origin lookup --job ID | --source S --center-hz N --bandwidth-hz N [--modulation fm,fsk]`",
        "`job_context.origins`",
        "`modulation: null` reads as unknown",
        "`from_note`",
        "kind: source, source}",
        "remote source without a position",
        "consistent with",
        "`origin_lookup`'s `origin` answer",
        "--protocol origin",
    ] {
        assert!(md.contains(needle), "missing {needle}");
    }
}

#[test]
fn the_classify_note_lists_all_ten_labels() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    let start = md.find("### classify\n").expect("a classify section");
    let rest = &md[start + "### classify\n".len()..];
    let note = &rest[..rest.find("\n### ").unwrap_or(rest.len())];
    for label in [
        "noise", "ook", "fsk", "wfm", "psk", "am", "ssb", "fm", "carrier", "unknown",
    ] {
        assert!(
            note.contains(&format!("`{label}`")),
            "missing label {label}"
        );
    }
    for needle in [
        "`features`",
        "`choice`",
        "`could_prove`",
        "`runner_up`",
        "`cannot_tell`",
    ] {
        assert!(note.contains(needle), "missing {needle}");
    }
}
