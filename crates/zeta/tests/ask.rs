//! `zeta ask` against a fake OpenAI-compatible model.

mod common;

use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use common::{ServeProc, zeta_remote};
use serde_json::{Value, json};
use zeta_agent::fake::{FakeLlm, text_response, tool_call_response};
use zeta_source_file::fixtures::write_tone;

const SECRET: &str = "a-long-enough-secret";

/// Run `zeta <args>` (stdin piped from `stdin` when given) off the async runtime,
/// so the in-process fake keeps serving meanwhile.
async fn zeta(args: Vec<String>, stdin: Option<&'static str>) -> Output {
    tokio::task::spawn_blocking(move || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_zeta"));
        for k in [
            "ZETA_NODE",
            "ZETA_SECRET",
            "ZETA_LLM_URL",
            "ZETA_LLM_MODEL",
            "ZETA_LLM_KEY",
        ] {
            cmd.env_remove(k);
        }
        cmd.args(args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().expect("spawn zeta");
        if let Some(text) = stdin {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
        }
        child.wait_with_output().unwrap()
    })
    .await
    .unwrap()
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn local_args(dir: &Path, meta: &Path, fake: &FakeLlm, rest: &[&str]) -> Vec<String> {
    let mut a = s(&["--state-dir"]);
    a.push(dir.join("state").display().to_string());
    a.push("--source-file".into());
    a.push(format!("tone={}", meta.display()));
    a.extend(s(rest));
    a.extend(s(&["--llm-url", &fake.url, "--llm-model", "fake"]));
    a
}

fn json_out(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout not JSON ({e}): {:?}",
            String::from_utf8_lossy(&o.stdout)
        )
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_local_lists_sources_via_fake_llm() {
    let dir = tempfile::tempdir().unwrap();
    let meta = write_tone(dir.path());
    let fake = FakeLlm::start(
        vec![
            (200, tool_call_response(&[("source_list", json!({}))])),
            (200, text_response("tone", "stop")),
        ],
        vec![],
    )
    .await;
    let out = zeta(
        local_args(
            dir.path(),
            &meta,
            &fake,
            &["ask", "what sources are there?"],
        ),
        None,
    )
    .await;
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let t = json_out(&out);
    assert_eq!(t["calls"][0]["tool"], "source_list");
    assert_eq!(t["calls"][0]["result"]["value"][0]["id"], "tone");
    assert_eq!(t["answer"], "tone");
    // No radio flags: no context, the CLI caller.
    assert_eq!(t["selection"]["policy"], "free-first", "{t}");
    assert_eq!(t["selection"]["caller"]["transport"], "cli", "{t}");
    assert_eq!(t["selection"]["candidates"], json!(["tone"]), "{t}");
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_reads_request_from_stdin() {
    let dir = tempfile::tempdir().unwrap();
    let meta = write_tone(dir.path());
    let fake = FakeLlm::start(
        vec![
            (200, tool_call_response(&[("source_list", json!({}))])),
            (200, text_response("tone", "stop")),
        ],
        vec![],
    )
    .await;
    let out = zeta(
        local_args(dir.path(), &meta, &fake, &["ask"]),
        Some("what sources are there?\n"),
    )
    .await;
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let reqs = fake.requests.lock().unwrap();
    assert_eq!(reqs[0]["messages"][1]["content"], "what sources are there?");
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_prose_on_command_exits_1() {
    let dir = tempfile::tempdir().unwrap();
    let meta = write_tone(dir.path());
    let fake = FakeLlm::start(vec![(200, text_response("ok", "stop"))], vec![]).await;
    let out = zeta(
        local_args(dir.path(), &meta, &fake, &["ask", "tune tone to 100 MHz"]),
        None,
    )
    .await;
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(json_out(&out)["error"], "no_tool_call");
}

#[tokio::test(flavor = "multi_thread")]
async fn system_prompt_and_tools_come_from_operating_guide() {
    let dir = tempfile::tempdir().unwrap();
    let meta = write_tone(dir.path());
    let fake = FakeLlm::start(vec![(200, text_response("ok", "stop"))], vec![]).await;
    let out = zeta(
        local_args(
            dir.path(),
            &meta,
            &fake,
            &["ask", "what sources are there?"],
        ),
        None,
    )
    .await;
    assert!(out.status.code().is_some(), "{out:?}");
    let md = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../OPERATING.md"))
        .unwrap();
    let reqs = fake.requests.lock().unwrap();
    // The guide's prompt, then the request's `## This request` section.
    let system = reqs[0]["messages"][0]["content"].as_str().unwrap();
    let head = format!("{}\n## This request\n", zeta_client::system_prompt(&md));
    assert!(system.starts_with(&head), "{system}");
    assert!(
        system.contains("No default radio (no radio in focus)."),
        "{system}"
    );
    let names: Vec<&str> = reqs[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    let schema = zeta_core::ops::schema();
    let ops: Vec<&str> = schema["op"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["properties"]["op"]["const"].as_str().unwrap())
        .collect();
    assert_eq!(names, ops);
}

/// A guide in `OPERATING.md`'s shape whose rule and `source_list` note are markers.
const MARKED_GUIDE: &str = "# A test guide\n\nThe intro.\n\n## Rules\n\n- MARKER_RULE\n\n\
## Operations\n\n### source_list\n\nMARKER_NOTE\n";

/// Write [`MARKED_GUIDE`] into `dir` and return its path.
fn write_marked_guide(dir: &Path) -> String {
    let path = dir.join("guide.md");
    std::fs::write(&path, MARKED_GUIDE).unwrap();
    path.display().to_string()
}

/// The first request carries the marked guide: its rule in the system prompt, its note
/// as `source_list`'s tool description.
fn assert_marked_guide_reached_the_model(fake: &FakeLlm, out: &Output) {
    let first = match fake.requests.lock().unwrap().first() {
        Some(r) => r.clone(),
        None => panic!("no model request: {out:?}"),
    };
    let system = first["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("MARKER_RULE"), "{system}");
    let tool = first["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["function"]["name"] == "source_list")
        .unwrap();
    let description = tool["function"]["description"].as_str().unwrap();
    assert!(description.contains("MARKER_NOTE"), "{description}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guide_file_replaces_the_prompt_and_the_tool_notes() {
    let dir = tempfile::tempdir().unwrap();
    let meta = write_tone(dir.path());
    let guide = write_marked_guide(dir.path());
    let fake = FakeLlm::start(vec![(200, text_response("ok", "stop"))], vec![]).await;
    let out = zeta(
        local_args(
            dir.path(),
            &meta,
            &fake,
            &["ask", "--guide-file", &guide, "list the sources"],
        ),
        None,
    )
    .await;
    assert_marked_guide_reached_the_model(&fake, &out);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_guide_file_wins_over_a_serving_nodes_guide() {
    let dir = tempfile::tempdir().unwrap();
    let p = ServeProc::start(dir.path(), SECRET);
    let guide = write_marked_guide(dir.path());
    let fake = FakeLlm::start(vec![(200, text_response("ok", "stop"))], vec![]).await;
    let mut a = s(&["--node", &p.url, "--secret", SECRET, "ask"]);
    a.extend(s(&["--guide-file", &guide, "list the sources"]));
    a.extend(s(&["--llm-url", &fake.url, "--llm-model", "fake"]));
    let out = zeta(a, None).await;
    assert_marked_guide_reached_the_model(&fake, &out);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_guide_file_fails_before_any_request() {
    let dir = tempfile::tempdir().unwrap();
    let meta = write_tone(dir.path());
    let missing = dir.path().join("no-such-guide.md").display().to_string();
    let fake = FakeLlm::start(vec![(200, text_response("ok", "stop"))], vec![]).await;
    let out = zeta(
        local_args(
            dir.path(),
            &meta,
            &fake,
            &["ask", "--guide-file", &missing, "list the sources"],
        ),
        None,
    )
    .await;
    assert_ne!(out.status.code(), Some(0), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!("--guide-file {missing}: ")),
        "{stderr}"
    );
    assert!(fake.requests.lock().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_remote_starts_job_on_serving_node() {
    let dir = tempfile::tempdir().unwrap();
    let p = ServeProc::start(dir.path(), SECRET);
    assert_eq!(p.dir, dir.path());
    let fake = FakeLlm::start(
        vec![
            (
                200,
                tool_call_response(&[(
                    "job_start",
                    json!({"kind":"passthrough","source":"tone","center_hz":100000000,"bandwidth_hz":48000,"deviation_hz":null,"sideband":null,"elastic":false,"replace":[]}),
                )]),
            ),
            (200, text_response("Started.", "stop")),
        ],
        vec![],
    )
    .await;
    let mut a = s(&["--node", &p.url, "--secret", SECRET, "ask"]);
    a.push("start a passthrough job on tone at 100 MHz, 48 kHz wide".into());
    a.extend(s(&["--llm-url", &fake.url, "--llm-model", "fake"]));
    let out = zeta(a, None).await;
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let url = p.url.clone();
    let listed = tokio::task::spawn_blocking(move || {
        zeta_remote(&url, SECRET, &["job", "list"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone()
    })
    .await
    .unwrap();
    let jobs: Value = serde_json::from_slice(&listed).unwrap();
    let arr = jobs["value"].as_array().unwrap();
    assert_eq!(arr.len(), 1, "{jobs}");
    assert_eq!(arr[0]["state"]["status"], "running");
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_allow_stop_flag_reaches_the_agent() {
    for (flag, want) in [(Some("--allow-stop"), "unknown"), (None, "not_allowed")] {
        let dir = tempfile::tempdir().unwrap();
        let meta = write_tone(dir.path());
        let fake = FakeLlm::start(
            vec![
                (
                    200,
                    tool_call_response(&[("job_stop", json!({"job": "nope"}))]),
                ),
                (200, text_response("done", "stop")),
            ],
            vec![],
        )
        .await;
        let mut rest = vec!["ask", "stop the job nope"];
        rest.extend(flag);
        let out = zeta(local_args(dir.path(), &meta, &fake, &rest), None).await;
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let t = json_out(&out);
        assert_eq!(t["calls"][0]["result"]["error"], want, "{t}");
    }
}
