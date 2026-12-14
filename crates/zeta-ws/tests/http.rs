//! HTTP API tests against a real server on loopback.

use std::sync::Arc;

use reqwest::StatusCode;
use serde_json::{Value, json};
use zeta_core::ops::{Op, OpResult};
use zeta_core::types::{Provenance, SourceId, Span, StreamKind, Timestamp};
use zeta_ws::auth::Secret;
use zeta_ws::testing::{TestOpts, TestServer, spawn, spawn_with};
use zeta_ws::{Health, Limits, ServerConfig, bind};

const BEARER: &str = "Bearer s3cret";

fn client() -> reqwest::Client {
    reqwest::Client::new()
}

async fn post_op(ts: &TestServer, auth: Option<&str>, body: &Value) -> reqwest::Response {
    let mut req = client().post(format!("{}/op", ts.url)).json(body);
    if let Some(a) = auth {
        req = req.header("authorization", a);
    }
    req.send().await.unwrap()
}

async fn get(ts: &TestServer, path: &str) -> reqwest::Response {
    client()
        .get(format!("{}{path}", ts.url))
        .header("authorization", BEARER)
        .send()
        .await
        .unwrap()
}

#[test]
fn apply_future_is_send() {
    fn is_send<T: Send>(_: &T) {}
    async fn f(n: &zeta_core::node::Node) {
        let fut = n.apply(Op::SourceList {});
        is_send(&fut);
        fut.await.ok();
    }
    let _ = f;
}

#[tokio::test]
async fn health_with_secret_is_ok() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let resp = get(&ts, "/health").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    let h: Health = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(h.status, "ok");
    assert_eq!(h.version, zeta_core::VERSION);
    // The websocket counters, from the server's own.
    for k in [
        "ws_dropped_slow",
        "ws_credit_skipped",
        "video_frames_sent",
        "video_frames_skipped",
    ] {
        assert_eq!(body[k], 0, "{k} in {body}");
    }
    // An older node's body, without them, still reads.
    let old = json!({"status": "ok", "version": "0", "build": "b", "uptime_s": 1,
        "ws_connections": 0, "stages_running": 0});
    let h: Health = serde_json::from_value(old).unwrap();
    assert_eq!(h.video_frames_sent, 0);
    ts.stop().await;
}

/// `/health` names the build the node runs, so a page can notice an upgrade and reload
/// (the crate version alone does not change between builds).
#[tokio::test]
async fn health_reports_the_build_id() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let h: Health = get(&ts, "/health").await.json().await.unwrap();
    assert!(!h.build.is_empty(), "build id is empty");
    assert_eq!(h.build, zeta_ws::build_id());
    // Without ZETA_BUILD_ID the id is `<version>+<executable mtime>`; with it, the override.
    match std::env::var("ZETA_BUILD_ID") {
        Ok(id) if !id.trim().is_empty() => assert_eq!(h.build, id.trim()),
        _ => assert!(
            h.build.starts_with(&format!("{}+", zeta_core::VERSION)),
            "build id {:?} does not start with the version",
            h.build
        ),
    }
    ts.stop().await;
}

/// `/health` counts the running jobs' stage tasks, back to 0 once they stop.
#[tokio::test]
async fn health_reports_running_stages() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let start = json!({"op":"job_start","kind":"passthrough","source":"tone",
        "center_hz":100_000_000,"bandwidth_hz":48_000,"deviation_hz":null,"sideband":null,"elastic":false,"replace":[]});
    let body: Value = post_op(&ts, Some(BEARER), &start)
        .await
        .json()
        .await
        .unwrap();
    let job = body["value"].as_str().expect("a job id").to_string();
    let h: Health = get(&ts, "/health").await.json().await.unwrap();
    assert!(h.stages_running >= 1, "{h:?}");
    let stop = json!({"op":"job_stop","job":job});
    assert_eq!(
        post_op(&ts, Some(BEARER), &stop).await.status(),
        StatusCode::OK
    );
    let h: Health = get(&ts, "/health").await.json().await.unwrap();
    assert_eq!(h.stages_running, 0, "{h:?}");
    ts.stop().await;
}

#[tokio::test]
async fn wrong_secret_is_401_and_op_not_applied() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let start = json!({"op":"job_start","kind":"passthrough","source":"tone",
        "center_hz":100_000_000,"bandwidth_hz":48_000,"deviation_hz":null,"sideband":null,"elastic":false,"replace":[]});
    for auth in [Some("Bearer wrong"), None, Some("Basic s3cret")] {
        let resp = post_op(&ts, auth, &start).await;
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{auth:?}");
        assert_eq!(resp.headers()["www-authenticate"], "Bearer");
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["error"], "other", "{auth:?}");
    }
    let resp = client()
        .get(format!("{}/schema", ts.url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        ts.node.apply(Op::JobList { all: false }).await,
        Ok(OpResult::Jobs(vec![]))
    );
    ts.stop().await;
}

#[tokio::test]
async fn op_ok_is_200_with_result() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let resp = post_op(&ts, Some(BEARER), &json!({"op":"source_list"})).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["result"], "sources");
    assert_eq!(body["value"][0]["id"], "tone");
    ts.stop().await;
}

#[tokio::test]
async fn op_records_carry_the_callers_transport() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let mut ops = ts.node.bus().subscribe(&ts.node.ops_stream()).unwrap();
    let send = |client_tag: Option<&'static str>| {
        let mut req = client()
            .post(format!("{}/op", ts.url))
            .header("authorization", BEARER)
            .json(&json!({"op": "source_list"}));
        if let Some(t) = client_tag {
            req = req.header("x-zeta-client", t);
        }
        req.send()
    };
    for (tag, want) in [
        (Some("ui"), "ui"),
        (None, "http"),
        (Some("agent"), "http"),
        (Some("local"), "http"),
    ] {
        assert_eq!(send(tag).await.unwrap().status(), StatusCode::OK);
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), ops.recv())
            .await
            .expect("ops frame within 5 s")
            .expect("ops stream open");
        let zeta_core::stream::Payload::Event(p) = frame.payload else {
            panic!("ops frame is not an Event");
        };
        assert_eq!(p["transport"], want, "header {tag:?}");
    }
    ts.stop().await;
}

#[tokio::test]
async fn ops_log_records_the_callers_transport() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let send = |body: Value| {
        client()
            .post(format!("{}/op", ts.url))
            .header("authorization", BEARER)
            .header("x-zeta-client", "ui")
            .json(&body)
            .send()
    };
    let resp = send(
        json!({"op":"job_start","kind":"passthrough","source":"tone",
        "center_hz":100_000_000,"bandwidth_hz":48_000,"deviation_hz":null,"sideband":null,"elastic":false,"replace":[]}),
    )
    .await
    .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let job: Value = resp.json().await.unwrap();
    let stop = send(json!({"op":"job_stop","job":job["value"]}))
        .await
        .unwrap();
    assert_eq!(stop.status(), StatusCode::OK);

    let text = std::fs::read_to_string(dir.path().join("state").join("ops.log")).unwrap();
    let lines: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(lines.iter().all(|l| l["transport"] == "ui"));
    assert_eq!(lines[0]["op"]["op"], "job_start");
    assert_eq!(lines[1]["op"]["op"], "job_stop");
    assert!(lines[0]["t_ns"].is_u64());
    ts.stop().await;
}

#[tokio::test]
async fn op_error_is_422_with_suggestion() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let op = json!({"op":"source_ensure","source":"tone","center_hz":100_000,"bandwidth_hz":48_000,"replace":[]});
    let resp = post_op(&ts, Some(BEARER), &op).await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "out_of_range");
    assert_eq!(body["field"], "center_hz");
    assert_eq!(body["suggested"], 100_000_000);
    ts.stop().await;
}

#[tokio::test]
async fn malformed_op_is_422_naming_field() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let op = json!({"op":"source_ensure","source":"tone","centre_hz":1,"bandwidth_hz":1});
    let resp = post_op(&ts, Some(BEARER), &op).await;
    assert_eq!(resp.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "other");
    let msg = body["message"].as_str().unwrap();
    assert!(msg.contains("centre_hz"), "{msg}");
    ts.stop().await;
}

#[tokio::test]
async fn oversized_body_is_413_json() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let resp = client()
        .post(format!("{}/op", ts.url))
        .header("authorization", BEARER)
        .header("content-type", "application/json")
        .body(vec![b' '; 2 << 20])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(
        resp.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("application/json")
    );
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "other");
    ts.stop().await;
}

#[tokio::test]
async fn busy_is_429() {
    let dir = tempfile::tempdir().unwrap();
    let opts = TestOpts {
        limits: Limits {
            max_concurrent_ops: 0,
            ..Limits::default()
        },
        ..TestOpts::default()
    };
    let ts = spawn_with(dir.path(), opts).await;
    let resp = post_op(&ts, Some(BEARER), &json!({"op":"source_list"})).await;
    assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "other");
    let msg = body["message"].as_str().unwrap();
    assert!(msg.starts_with("busy"), "{msg}");
    ts.stop().await;
}

#[tokio::test]
async fn schema_is_node_schema_verbatim() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let resp = get(&ts, "/schema").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body, ts.node.schema());
    ts.stop().await;
}

#[tokio::test]
async fn streams_and_operating_guide() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let prov = Provenance {
        source: SourceId("tone".into()),
        job: None,
        channel: None,
        span: Span {
            start_ns: Timestamp(0),
            end_ns: Timestamp(0),
        },
    };
    let id = ts.node.bus().register(StreamKind::Event, prov);
    let resp = get(&ts, "/streams").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    let ids: Vec<&str> = body
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&id.0.as_str()), "{ids:?}");
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(ids, sorted);

    let resp = get(&ts, "/operating-guide").await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        resp.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/markdown")
    );
    assert_eq!(resp.text().await.unwrap(), "# test guide\n");
    // The guide's older path still answers, for a client built before the rename.
    let old = get(&ts, "/agents-md").await;
    assert_eq!(old.status(), StatusCode::OK);
    assert_eq!(old.text().await.unwrap(), "# test guide\n");
    ts.stop().await;
}

#[tokio::test]
async fn bind_refuses_non_lan() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let cfg = ServerConfig {
        listen: "8.8.8.8:0".parse().unwrap(),
        secret: Secret::new("s3cret").unwrap(),
        operating_guide: String::new(),
        limits: Limits::default(),
        llm: None,
        speech: None,
    };
    let err = bind(Arc::clone(&ts.node), cfg).await.err().unwrap();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    ts.stop().await;
}

#[tokio::test]
async fn captures_are_served_with_the_bearer_and_404_without_a_record() {
    use zeta_core::bursts::NewCapture;
    use zeta_core::types::{Hz, JobId};
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let iq = vec![num_complex::Complex::new(0.5f32, -0.25); 16];
    let rec = ts
        .node
        .bursts()
        .write(
            NewCapture {
                source: SourceId("rx".into()),
                set: JobId("set".into()),
                center_hz: Hz(433_920_000),
                bandwidth_hz: Hz(10_000),
                sample_rate_hz: Hz(48_000),
                start_ns: 1,
                end_ns: 2,
                features: json!({}),
                signal: None,
                job: JobId("cap".into()),
                watch: None,
                allocations: json!([]),
                file_center_hz: None,
                trial: false,
            },
            &iq,
        )
        .unwrap();
    let resp = get(&ts, &format!("/captures/{}.sigmf-meta", rec.id)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["content-type"], "application/json");
    let meta: Value = resp.json().await.unwrap();
    assert_eq!(meta["global"]["core:sample_rate"], 48_000);
    let resp = get(&ts, &format!("/captures/{}.sigmf-data", rec.id)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["content-type"], "application/octet-stream");
    assert_eq!(resp.bytes().await.unwrap().len(), 16 * 8);
    // No bearer: 401. No record, or another name or extension: 404.
    let resp = client()
        .get(format!("{}/captures/{}.sigmf-meta", ts.url, rec.id))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    for name in [
        "01NOPE.sigmf-meta".to_string(),
        format!("{}.json", rec.id),
        rec.id.clone(),
        "..%2Findex.json".to_string(),
    ] {
        let resp = get(&ts, &format!("/captures/{name}")).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{name}");
    }
    ts.stop().await;
}

fn new_packet_capture() -> zeta_core::packets::NewPacketCapture {
    zeta_core::packets::NewPacketCapture {
        job: zeta_core::types::JobId("pk".into()),
        source: SourceId("rx".into()),
        center_hz: zeta_core::types::Hz(144_800_000),
        link_type: zeta_core::stream::LinkType::Ax25Kiss,
        mode: None,
        access: None,
        content: None,
        handler: None,
    }
}

#[tokio::test]
async fn a_capture_is_served_while_it_is_being_written() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let mut w = ts.node.packets().begin(new_packet_capture()).unwrap();
    let id = w.id().to_string();
    w.write(1, b"one").unwrap();
    w.write(2, b"two").unwrap();
    let resp = get(&ts, &format!("/captures/{id}.pcapng")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()["content-type"],
        "application/vnd.tcpdump.pcap"
    );
    assert_eq!(
        resp.headers()["content-disposition"],
        format!("attachment; filename=\"{id}.pcapng\"")
    );
    let body = resp.bytes().await.unwrap();
    assert_eq!(zeta_core::pcapng::read(&body).unwrap().1.len(), 2);
    w.write(3, b"three").unwrap();
    let body = get(&ts, &format!("/captures/{id}.pcapng"))
        .await
        .bytes()
        .await
        .unwrap();
    assert_eq!(zeta_core::pcapng::read(&body).unwrap().1.len(), 3);
    ts.stop().await;
}

#[tokio::test]
async fn only_a_packet_capture_id_is_served() {
    use zeta_core::bursts::NewCapture;
    use zeta_core::types::{Hz, JobId};
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let iq = vec![num_complex::Complex::new(0.5f32, -0.25); 16];
    let cap = ts
        .node
        .bursts()
        .write(
            NewCapture {
                source: SourceId("rx".into()),
                set: JobId("set".into()),
                center_hz: Hz(433_920_000),
                bandwidth_hz: Hz(10_000),
                sample_rate_hz: Hz(48_000),
                start_ns: 1,
                end_ns: 2,
                features: json!({}),
                signal: None,
                job: JobId("cap".into()),
                watch: None,
                allocations: json!([]),
                file_center_hz: None,
                trial: false,
            },
            &iq,
        )
        .unwrap();
    let mut w = ts.node.packets().begin(new_packet_capture()).unwrap();
    w.write(1, b"one").unwrap();
    for name in [
        "01NOPE000000000000000000000.pcapng".to_string(),
        format!("{}.pcapng", cap.id),
        format!("{}.sigmf-data", w.id()),
        format!("{}.sigmf-meta", w.id()),
        "..%2F..%2Fstate.pcapng".to_string(),
        ".pcapng".to_string(),
    ] {
        let resp = get(&ts, &format!("/captures/{name}")).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{name}");
    }
    ts.stop().await;
}

/// A capture of a row with `content` is served as any other: nothing gates on it.
#[tokio::test]
async fn a_capture_of_a_content_row_is_served() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let mut w = ts
        .node
        .packets()
        .begin(zeta_core::packets::NewPacketCapture {
            mode: Some("net_traffic".into()),
            content: Some(zeta_core::modes::Content::NetworkTraffic),
            ..new_packet_capture()
        })
        .unwrap();
    let id = w.id().to_string();
    w.write(1, b"one").unwrap();
    let resp = get(&ts, &format!("/captures/{id}.pcapng")).await;
    assert_eq!(resp.status(), StatusCode::OK);
    ts.stop().await;
}

/// A capture of a restricted row is answered exactly as an unknown id is.
#[tokio::test]
async fn a_restricted_capture_is_not_served() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let mut w = ts
        .node
        .packets()
        .begin(zeta_core::packets::NewPacketCapture {
            mode: Some("pager_text".into()),
            access: Some(zeta_core::modes::Access::Restricted),
            ..new_packet_capture()
        })
        .unwrap();
    let id = w.id().to_string();
    w.write(1, b"one").unwrap();
    assert!(ts.node.packets().get(&id).is_some());
    let unknown = "01NOPE000000000000000000000";
    let resp = get(&ts, &format!("/captures/{id}.pcapng")).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let body = resp.json::<Value>().await.unwrap();
    let resp = get(&ts, &format!("/captures/{unknown}.pcapng")).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let unknown_body = resp.json::<Value>().await.unwrap();
    assert_eq!(
        body["message"].as_str().unwrap().replace(&id, "<id>"),
        unknown_body["message"]
            .as_str()
            .unwrap()
            .replace(unknown, "<id>")
    );
    assert_eq!(body["error"], unknown_body["error"]);
    ts.stop().await;
}

/// An artefact a program row stored is served with its media type and length; the
/// bearer is required as for `/captures`; an unknown id, a wrong extension, `..`, an
/// encoded slash and a bare name are each 404.
#[tokio::test]
async fn artefacts_are_served_with_the_bearer_and_404_without_a_record() {
    use zeta_core::artefacts::NewArtefact;
    use zeta_core::types::{Hz, JobId};
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("picture.png");
    std::fs::write(&png, [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]).unwrap();
    let ts = spawn(dir.path()).await;
    let rec = ts
        .node
        .artefacts()
        .add(
            NewArtefact {
                job: JobId("j".into()),
                mode: Some("arf_decode".into()),
                handler: Some("handler".into()),
                center_hz: Hz(144_800_000),
                file: "picture.png".into(),
                access: None,
            },
            &png,
        )
        .unwrap();
    let resp = get(&ts, &format!("/artefacts/{}.png", rec.id)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers()["content-type"], "image/png");
    // The whole file's length, from the opened file itself.
    assert_eq!(resp.headers()["content-length"], "8");
    assert_eq!(resp.bytes().await.unwrap().len(), 8);
    // No bearer: 401.
    let resp = client()
        .get(format!("{}/artefacts/{}.png", ts.url, rec.id))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    // An unknown id, a wrong extension, `..`, an encoded slash and a bare name: 404.
    for name in [
        "01NOPE000000000000000000000.png".to_string(),
        format!("{}.json", rec.id),
        "..%2Findex.json".to_string(),
        "..%2F..%2Fstate.png".to_string(),
        rec.id.clone(),
    ] {
        let resp = get(&ts, &format!("/artefacts/{name}")).await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{name}");
    }
    ts.stop().await;
}

/// A stored `.png` replaced by a symlink to a file outside the store is not
/// served: the open follows no symlink, so the link's target is not read.
#[tokio::test]
async fn a_symlinked_artefact_is_not_served() {
    use zeta_core::artefacts::NewArtefact;
    use zeta_core::types::{Hz, JobId};
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("picture.png");
    std::fs::write(&png, [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]).unwrap();
    let ts = spawn(dir.path()).await;
    let rec = ts
        .node
        .artefacts()
        .add(
            NewArtefact {
                job: JobId("j".into()),
                mode: Some("arf_decode".into()),
                handler: Some("handler".into()),
                center_hz: Hz(144_800_000),
                file: "picture.png".into(),
                access: None,
            },
            &png,
        )
        .unwrap();
    // The stored file, replaced by a symlink to a file outside the store.
    let outside = dir.path().join("outside-secret.txt");
    std::fs::write(&outside, "the op log is not ours to serve").unwrap();
    std::fs::remove_file(&rec.path).unwrap();
    std::os::unix::fs::symlink(&outside, &rec.path).unwrap();
    let resp = get(&ts, &format!("/artefacts/{}.png", rec.id)).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let body = resp.text().await.unwrap();
    assert!(
        !body.contains("op"),
        "the link's target is not read: {body}"
    );
    ts.stop().await;
}

/// A delete whose index write fails (`index.json.tmp` as a directory, as on a
/// full disk) keeps the record and its file: the artefact is still listed, and
/// `GET` still serves it. The retry, once the fault is cleared, deletes it.
#[tokio::test]
async fn a_delete_whose_index_write_fails_keeps_the_file_served() {
    use zeta_core::artefacts::NewArtefact;
    use zeta_core::ops::Op;
    use zeta_core::types::{Hz, JobId};
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("picture.png");
    std::fs::write(&png, [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]).unwrap();
    let ts = spawn(dir.path()).await;
    let rec = ts
        .node
        .artefacts()
        .add(
            NewArtefact {
                job: JobId("j".into()),
                mode: Some("arf_decode".into()),
                handler: Some("handler".into()),
                center_hz: Hz(144_800_000),
                file: "picture.png".into(),
                access: None,
            },
            &png,
        )
        .unwrap();
    let tmp = dir
        .path()
        .join("state")
        .join("artefacts")
        .join("index.json.tmp");
    std::fs::create_dir(&tmp).unwrap();
    let e = ts
        .node
        .apply(Op::ArtefactsDelete {
            artefact: rec.id.clone(),
        })
        .await
        .unwrap_err();
    std::fs::remove_dir(&tmp).unwrap();
    assert!(e.to_string().contains(&rec.id), "the delete failed: {e}");
    assert_eq!(ts.node.artefacts().list().len(), 1, "still listed");
    let resp = get(&ts, &format!("/artefacts/{}.png", rec.id)).await;
    assert_eq!(resp.status(), StatusCode::OK, "still served");
    assert_eq!(resp.headers()["content-length"], "8");
    ts.node
        .apply(Op::ArtefactsDelete {
            artefact: rec.id.clone(),
        })
        .await
        .unwrap();
    let resp = get(&ts, &format!("/artefacts/{}.png", rec.id)).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    ts.stop().await;
}

/// The stored file replaced by a directory is a 404, not a 200 whose body
/// fails to read: what the route serves is a regular file.
#[tokio::test]
async fn a_directory_in_place_of_a_stored_artefact_is_not_served() {
    use zeta_core::artefacts::NewArtefact;
    use zeta_core::types::{Hz, JobId};
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("picture.png");
    std::fs::write(&png, [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]).unwrap();
    let ts = spawn(dir.path()).await;
    let rec = ts
        .node
        .artefacts()
        .add(
            NewArtefact {
                job: JobId("j".into()),
                mode: Some("arf_decode".into()),
                handler: Some("handler".into()),
                center_hz: Hz(144_800_000),
                file: "picture.png".into(),
                access: None,
            },
            &png,
        )
        .unwrap();
    std::fs::remove_file(&rec.path).unwrap();
    std::fs::create_dir(&rec.path).unwrap();
    let resp = get(&ts, &format!("/artefacts/{}.png", rec.id)).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    ts.stop().await;
}

/// The UNIX epoch in nanoseconds now (a fresh record's `time_ns`).
fn now_ns() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

/// An artefact of a restricted row, written by hand into the index (the store refuses
/// to add one), is answered exactly as an unknown id is.
#[tokio::test]
async fn a_restricted_artefact_is_not_served() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("state").join("artefacts");
    std::fs::create_dir_all(&store).unwrap();
    // A ULID (26 Crockford base32 characters: no `I`, `L`, `O` or `U`).
    let id = "01ARRESTED0000000000000000";
    std::fs::write(store.join(format!("{id}.png")), b"secret").unwrap();
    std::fs::write(
        store.join("index.json"),
        serde_json::json!([{
            "id": id,
            "job": "j",
            "mode": "pager_text",
            "handler": null,
            "center_hz": 0,
            "file": "picture.png",
            "media_type": "image/png",
            "time_ns": now_ns(),
            "bytes": 6,
            "access": "restricted",
        }])
        .to_string(),
    )
    .unwrap();
    let ts = spawn(dir.path()).await;
    assert!(ts.node.artefacts().get(id).is_some());
    let unknown = "01NOPE000000000000000000000";
    let resp = get(&ts, &format!("/artefacts/{id}.png")).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let body = resp.json::<Value>().await.unwrap();
    let resp = get(&ts, &format!("/artefacts/{unknown}.png")).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let unknown_body = resp.json::<Value>().await.unwrap();
    assert_eq!(
        body["message"].as_str().unwrap().replace(id, "<id>"),
        unknown_body["message"]
            .as_str()
            .unwrap()
            .replace(unknown, "<id>")
    );
    assert_eq!(body["error"], unknown_body["error"]);
    ts.stop().await;
}
