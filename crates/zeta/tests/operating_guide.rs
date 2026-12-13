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
    assert_eq!(variants.len(), 66);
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
    // A note of several paragraphs stays inside its row's item: each later paragraph
    // is indented.
    let section = &md[rows..at("## Field craft\n")];
    let body: Vec<&str> = section.lines().skip(3).filter(|l| !l.is_empty()).collect();
    assert!(
        body.iter().any(|l| l.starts_with("  ")),
        "no note has a second paragraph"
    );
    for l in body {
        assert!(
            l.starts_with("- `") || l.starts_with("  "),
            "outside an item: {l:?}"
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
        "CLI: `zeta capture decode --capture <id> --kind aprs_decode [--handler ID] [--option NAME=VALUE]... [--packets]`",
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
fn artefact_ops_are_in_the_guide() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    for needle in [
        "CLI: `zeta artefacts list",
        "CLI: `zeta artefacts delete --artefact <id>`",
        "\"op\":\"artefacts_delete\"",
        "GET /artefacts/<id>.<ext>",
        // The row's `decoder.artefacts` names the files the store keeps.
        "decoder.artefacts",
        // A restricted row stores no artefacts.
        "A restricted row stores no artefacts",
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
        "--bursts-dir PATH",
        "ZETA_BURSTS_DIR",
        "bursts/volatile-dir",
        "--artefacts-keep-bytes N",
        "ZETA_ARTEFACTS_KEEP_BYTES",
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

/// `zeta operating-guide --page <name>` on stdout.
fn page(name: &str) -> String {
    let out = zeta()
        .args(["operating-guide", "--page", name])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    String::from_utf8(out).unwrap()
}

/// The error schema, as `zeta schema` publishes it.
fn error_schema() -> Value {
    let out = zeta()
        .args(["--json", "schema"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: Value = serde_json::from_slice(&out).unwrap();
    v["value"]["error"].clone()
}

const ERROR_TAGS: [&str; 8] = [
    "out_of_range",
    "conflict",
    "unknown",
    "ring",
    "graph",
    "other",
    "duplicate",
    "no_handler",
];

/// The `### <id>` section of `md`, up to the next `### ` heading.
fn section<'a>(md: &'a str, id: &str) -> &'a str {
    let at = md
        .find(&format!("\n### {id}\n"))
        .unwrap_or_else(|| panic!("no section for {id}"));
    let rest = &md[at + 1..];
    &rest[..rest[1..].find("\n### ").map_or(rest.len(), |n| n + 1)]
}

#[test]
fn modes_page_lists_every_embedded_row() {
    let md = page("modes");
    assert!(
        md.starts_with("<!-- generated by zeta operating-guide --page modes; do not edit -->\n"),
        "{}",
        &md[..md.len().min(200)]
    );
    let ids: Vec<String> = zeta_core::modes::ModeRegistry::embedded()
        .iter()
        .map(|(file, text)| {
            let row: Value = serde_json::from_str(text).unwrap_or_else(|e| panic!("{file}: {e}"));
            row["id"].as_str().expect("an id").to_string()
        })
        .collect();
    assert!(ids.len() > 20, "{ids:?}");
    for id in &ids {
        section(&md, id);
    }
    // Each section names the bandwidth, the handlers and their programs; the page says
    // how to ask a node.
    assert!(md.contains("`modes_list`"), "no pointer to modes_list");
    let aprs = section(&md, "aprs_decode");
    assert!(aprs.contains("Bandwidth: 12.5 kHz."), "{aprs}");
    assert!(aprs.contains("`builtin`"), "{aprs}");
    assert!(
        aprs.contains("`onair`") && aprs.contains("`onair-rx`"),
        "{aprs}"
    );
    let dmr = section(&md, "dmr_decode");
    assert!(dmr.contains("`zeta-mbe`"), "{dmr}");
}

#[test]
fn modes_page_names_no_host_readiness() {
    let md = page("modes");
    for word in md.split(|c: char| !c.is_alphanumeric() && c != '_') {
        let w = word.to_ascii_lowercase();
        assert!(
            w != "ready" && w != "unavailable",
            "the modes page states readiness ({word:?}), which depends on the host"
        );
    }
}

#[test]
fn errors_page_covers_every_variant() {
    let md = page("errors");
    assert!(
        md.starts_with("<!-- generated by zeta operating-guide --page errors; do not edit -->\n"),
        "{}",
        &md[..md.len().min(200)]
    );
    for tag in ERROR_TAGS {
        let s = section(&md, tag);
        assert!(s.contains("What to do"), "{tag}: no remedy\n{s}");
    }
    // The field tables, from the schema's properties.
    assert!(section(&md, "conflict").contains("| `holders` |"), "{md}");
    assert!(
        section(&md, "out_of_range").contains("| `suggested` |"),
        "{md}"
    );
    // A `detail` lists its causes.
    assert!(section(&md, "ring").contains("`too_old`"), "{md}");
    assert!(section(&md, "graph").contains("`unknown_stage`"), "{md}");
}

/// The guide's `## Errors` section sits between the rules and the running notes, with one
/// line per error tag: its description's first sentence, then what to do.
#[test]
fn the_guide_lists_every_error_after_the_rules() {
    let md = zeta()
        .arg("operating-guide")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let md = String::from_utf8(md).unwrap();
    let rules = md.find("\n## Rules\n").expect("rules");
    let errors = md.find("\n## Errors\n").expect("errors section");
    let running = md.find("\n## Running the node\n").expect("running");
    assert!(rules < errors && errors < running, "errors out of place");
    let block = &md[errors..running];
    assert!(block.contains("`suggested`"), "{block}");
    let schema = error_schema();
    for (tag, v) in ERROR_TAGS.iter().zip(schema["oneOf"].as_array().unwrap()) {
        let line = block
            .lines()
            .find(|l| l.starts_with(&format!("- `{tag}`: ")))
            .unwrap_or_else(|| panic!("no line for {tag}\n{block}"));
        let d = v["description"].as_str().unwrap();
        let first: String = d.split_whitespace().take(4).collect::<Vec<_>>().join(" ");
        assert!(line.contains(&first), "{tag}: {line}");
        assert!(!line.contains("What to do:"), "{tag}: {line}");
        // The remedy follows: the first words of the "What to do:" paragraph, its first
        // letter capitalised in the line.
        let todo = d
            .split("What to do:")
            .nth(1)
            .unwrap_or_else(|| panic!("{tag}: no remedy in the schema"));
        let want = todo
            .split_whitespace()
            .take(4)
            .collect::<Vec<_>>()
            .join(" ");
        let (head, rest) = want.split_at(1);
        let capitalised = format!("{}{rest}", head.to_uppercase());
        assert!(
            line.contains(&want) || line.contains(&capitalised),
            "{tag}: remedy missing: {want}\n{line}"
        );
    }
}

#[test]
fn every_error_variant_has_a_description() {
    let schema = error_schema();
    let variants = schema["oneOf"].as_array().expect("error oneOf");
    let tags: Vec<&str> = variants
        .iter()
        .map(|v| v["properties"]["error"]["const"].as_str().unwrap())
        .collect();
    assert_eq!(tags, ERROR_TAGS);
    for v in variants {
        let tag = v["properties"]["error"]["const"].as_str().unwrap();
        let d = v["description"].as_str().unwrap_or("");
        assert!(
            d.contains("What to do"),
            "{tag}: description lacks a remedy: {d:?}"
        );
        // A note for the code's readers is not the schema's prose.
        assert!(
            !d.contains("variant"),
            "{tag}: a code comment leaked: {d:?}"
        );
        for (field, s) in v["properties"].as_object().unwrap() {
            if field != "error" {
                assert!(
                    s["description"].as_str().is_some_and(|d| !d.is_empty()),
                    "{tag}.{field}: no description"
                );
            }
        }
    }
}

/// The causes a `detail` lists (`RingError`, `GraphError`) each have a description: an
/// empty Meaning cell on the errors page fails here.
#[test]
fn every_error_cause_has_a_description() {
    let schema = error_schema();
    for def in ["RingError", "GraphError"] {
        let causes = schema["$defs"][def]["oneOf"]
            .as_array()
            .unwrap_or_else(|| panic!("{def}: no oneOf"));
        assert!(!causes.is_empty(), "{def}: no causes");
        for c in causes {
            let cause = c["properties"]["cause"]["const"].as_str().unwrap();
            assert!(
                c["description"]
                    .as_str()
                    .is_some_and(|d| !d.trim().is_empty()),
                "{def}.{cause}: no description"
            );
        }
    }
}

#[test]
fn committed_pages_match_rendering() {
    for name in ["modes", "errors"] {
        zeta()
            .args(["operating-guide", "--page", name, "--check"])
            .assert()
            .success();
    }
}

#[test]
fn page_check_fails_on_drift() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("modes.md");
    let md = page("modes");
    std::fs::write(&path, &md).unwrap();
    let check = || {
        let mut cmd = zeta();
        cmd.args(["operating-guide", "--page", "modes", "--check", "--file"])
            .arg(&path);
        cmd
    };
    check().assert().success();
    std::fs::write(&path, md.replacen("### aprs_decode", "### aprs_decoder", 1)).unwrap();
    let out = check().assert().code(1).get_output().stderr.clone();
    let err = String::from_utf8(out).unwrap();
    assert!(err.contains("first difference at line"), "{err}");
    // The hint regenerates the file that was checked, not the committed page.
    let hint = format!(
        "regenerate with `zeta operating-guide --page modes > {}`",
        path.display()
    );
    assert!(err.contains(&hint), "{err}");
}

#[test]
fn page_and_skill_conflict() {
    zeta()
        .args(["operating-guide", "--page", "modes", "--skill"])
        .assert()
        .failure();
}
