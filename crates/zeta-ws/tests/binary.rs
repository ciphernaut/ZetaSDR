//! Binary stream mode: VRT for IQ, the typed envelope for the rest, and credits.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use zeta_core::ops::Op;
use zeta_core::stream::{Frame, Payload, VideoFormat, VideoPart};
use zeta_core::types::{
    ChannelId, Hz, Provenance, SourceId, Span, StreamId, StreamKind, Timestamp,
};
use zeta_vrt::{ContextPacket, VrtDecoder};
use zeta_ws::WsMessage;
use zeta_ws::testing::{TestServer, spawn};
use zeta_ws::wire::parse_envelope;

const BEARER: &str = "Bearer s3cret";

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn connect(ts: &TestServer, id: &str, query: &str) -> Result<Ws, WsError> {
    let mut req = format!("ws://{}/stream/{id}{query}", ts.addr)
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("authorization", BEARER.parse().unwrap());
    connect_async(req).await.map(|(ws, _)| ws)
}

/// Start a passthrough job on `tone` at 48 kHz and return its IQ output stream.
async fn iq_stream(ts: &TestServer) -> StreamId {
    let op: Op = serde_json::from_value(json!({"op":"job_start","kind":"passthrough",
        "source":"tone","center_hz":100_000_000,"bandwidth_hz":48_000,"deviation_hz":null,"sideband":null,"elastic":false,"replace":[]}))
    .unwrap();
    ts.node.apply(op).await.expect("job starts");
    ts.node
        .bus()
        .list()
        .into_iter()
        .find(|i| i.kind == StreamKind::Iq && i.provenance.job.is_some())
        .expect("job iq stream")
        .id
}

async fn credit(ws: &mut Ws, packets: i64) {
    let text = json!({"type":"credit","packets":packets}).to_string();
    ws.send(Message::Text(text.into())).await.unwrap();
}

/// The next text or binary message within `within`, or `None` if none came.
async fn next(ws: &mut Ws, within: Duration) -> Option<Message> {
    loop {
        match tokio::time::timeout(within, ws.next()).await {
            Err(_) => return None,
            Ok(m) => match m.expect("socket ended").expect("socket error") {
                m @ (Message::Text(_) | Message::Binary(_)) => return Some(m),
                _ => continue,
            },
        }
    }
}

/// The `missed` of the next message, which must be `lagged`.
async fn lagged(ws: &mut Ws) -> u64 {
    match next(ws, Duration::from_secs(5)).await {
        Some(Message::Text(t)) => match serde_json::from_str(&t).unwrap() {
            WsMessage::Lagged { missed } => missed,
            other => panic!("expected lagged, got {other:?}"),
        },
        other => panic!("expected lagged text, got {other:?}"),
    }
}

/// The next binary message and the `missed` of a `lagged` before it (0 if none).
async fn binary_after_lag(ws: &mut Ws) -> (u64, Vec<u8>) {
    match next(ws, Duration::from_secs(5)).await {
        Some(Message::Binary(b)) => (0, b.to_vec()),
        Some(Message::Text(t)) => match serde_json::from_str(&t).unwrap() {
            WsMessage::Lagged { missed } => (missed, binary(ws).await),
            other => panic!("expected lagged, got {other:?}"),
        },
        other => panic!("expected a message, got {other:?}"),
    }
}

async fn binary(ws: &mut Ws) -> Vec<u8> {
    match next(ws, Duration::from_secs(5)).await {
        Some(Message::Binary(b)) => b.to_vec(),
        other => panic!("expected binary, got {other:?}"),
    }
}

#[tokio::test]
async fn binary_iq_stream_is_vrt_after_credit() {
    // No credit, nothing; credit 4 yields `lagged` for the ~3 frames skipped meanwhile, then a
    // context packet and data packets of the 4800-sample blocks.
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = iq_stream(&ts).await;
    let mut ws = connect(&ts, &id.0, "?format=binary").await.unwrap();
    assert!(next(&mut ws, Duration::from_millis(300)).await.is_none());
    credit(&mut ws, 4).await;
    let skipped = lagged(&mut ws).await;
    assert!((1..=6).contains(&skipped), "skipped {skipped}");
    let packets = [
        binary(&mut ws).await,
        binary(&mut ws).await,
        binary(&mut ws).await,
        binary(&mut ws).await,
    ];
    let ctx = ContextPacket::decode(&packets[0]).expect("first is a context packet");
    assert_eq!(ctx.sample_rate_hz, 48_000);
    assert_eq!(ctx.bandwidth_hz, 48_000);
    assert_eq!(ctx.stream_id, zeta_vrt::stream_id_of(&id.0));
    let mut d = VrtDecoder::new();
    let mut decoded = Vec::new();
    for p in &packets {
        if let Some(got) = d.feed(p).unwrap() {
            decoded.push(got);
        }
    }
    assert!(!decoded.is_empty());
    for got in &decoded {
        assert_eq!(got.samples.len(), 4800);
        assert_eq!(got.meta.sample_rate_hz, 48_000);
        assert_eq!(got.missed_packets, 0);
    }
    // Credit spent: nothing more arrives.
    assert!(next(&mut ws, Duration::from_millis(300)).await.is_none());
    drop(ws);
    ts.stop().await;
}

#[tokio::test]
async fn credit_zero_skips_and_reports_lagged() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = iq_stream(&ts).await;
    let mut text = connect(&ts, &id.0, "").await.unwrap();
    let mut ws = connect(&ts, &id.0, "?format=binary").await.unwrap();
    credit(&mut ws, 2).await;
    // Frames published before the credit arrived, if any, were skipped too.
    let (early, context) = binary_after_lag(&mut ws).await;
    let first = [context, binary(&mut ws).await];
    assert!(ContextPacket::decode(&first[0]).is_ok());
    tokio::time::sleep(Duration::from_millis(600)).await;
    credit(&mut ws, 4).await;
    let missed = lagged(&mut ws).await;
    assert!(missed >= 4, "missed {missed}");
    let resumed = binary(&mut ws).await;
    let mut d = VrtDecoder::new();
    d.feed(&first[0]).unwrap();
    d.feed(&first[1]).unwrap().expect("data");
    let got = d.feed(&resumed).unwrap().expect("data after lag");
    assert_eq!(got.samples.len(), 4800);
    assert!(ts.stats.get().ws_credit_skipped >= early + 4);

    // The text socket was never throttled: every frame of the period is there.
    let mut frames = 0;
    while let Some(m) = next(&mut text, Duration::from_millis(50)).await {
        match m {
            Message::Text(t) => match serde_json::from_str(&t).unwrap() {
                WsMessage::Frame(f) => {
                    assert_eq!(f.kind, StreamKind::Iq);
                    frames += 1;
                }
                other => panic!("text socket got {other:?}"),
            },
            other => panic!("text socket got {other:?}"),
        }
        if frames >= 6 {
            break;
        }
    }
    assert!(frames >= 6, "text socket got {frames} frames");
    drop((ws, text));
    ts.stop().await;
}

#[tokio::test]
async fn audio_binary_frames_are_envelopes() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let prov = Provenance {
        source: SourceId("tone".to_string()),
        job: None,
        channel: Some(ChannelId("c1".to_string())),
        span: Span {
            start_ns: Timestamp(1_000),
            end_ns: Timestamp(2_000),
        },
    };
    let id = ts.node.bus().register(StreamKind::Audio, prov.clone());
    let mut ws = connect(&ts, &id.0, "?format=binary").await.unwrap();
    credit(&mut ws, 1).await;
    // The credit is read before the frame arrives.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let samples: Vec<f32> = vec![0.5, -0.25, 1.0e-7, -1.0, 0.123_456_79];
    ts.node.bus().publish(Frame {
        stream: id.clone(),
        kind: StreamKind::Audio,
        provenance: prov.clone(),
        payload: Payload::Audio {
            sample_rate_hz: Hz(48_000),
            channels: 1,
            samples: Arc::from(samples.clone()),
        },
    });
    let bytes = binary(&mut ws).await;
    let (header, body) = parse_envelope(&bytes).unwrap();
    assert_eq!(header.kind, StreamKind::Audio);
    assert_eq!(header.stream, id);
    assert_eq!(header.payload["samples"], 5);
    assert_eq!(header.payload["sample_rate_hz"], 48_000);
    assert_eq!(header.payload["channels"], 1);
    assert_eq!(body.len(), samples.len() * 4);
    let back: Vec<f32> = body
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    assert_eq!(back, samples);

    // Two interleaved channels: `samples` stays per channel, the body holds both.
    credit(&mut ws, 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let stereo: Vec<f32> = vec![0.5, -0.5, 0.25, -0.25, 0.125, -0.125];
    ts.node.bus().publish(Frame {
        stream: id.clone(),
        kind: StreamKind::Audio,
        provenance: prov,
        payload: Payload::Audio {
            sample_rate_hz: Hz(48_000),
            channels: 2,
            samples: Arc::from(stereo.clone()),
        },
    });
    let bytes = binary(&mut ws).await;
    let (header, body) = parse_envelope(&bytes).unwrap();
    assert_eq!(header.payload["channels"], 2);
    assert_eq!(header.payload["samples"], 3);
    assert_eq!(body.len(), 3 * 2 * 4);
    let back: Vec<f32> = body
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    assert_eq!(back, stereo);
    drop(ws);
    ts.stop().await;
}

#[tokio::test]
async fn bad_format_is_400_and_bad_credit_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = iq_stream(&ts).await;
    match connect(&ts, &id.0, "?format=vrt").await {
        Err(WsError::Http(resp)) => assert_eq!(resp.status().as_u16(), 400),
        Err(e) => panic!("expected 400, got {e}"),
        Ok(_) => panic!("expected 400, got an open socket"),
    }
    let mut ws = connect(&ts, &id.0, "?format=binary").await.unwrap();
    credit(&mut ws, 0).await;
    credit(&mut ws, 4097).await;
    credit(&mut ws, -1).await;
    ws.send(Message::Text("{not json".into())).await.unwrap();
    ws.send(Message::Text(r#"{"type":"lagged","missed":9}"#.into()))
        .await
        .unwrap();
    assert!(next(&mut ws, Duration::from_millis(300)).await.is_none());
    credit(&mut ws, 1).await;
    // Every frame of the last 300 ms was skipped: none of the bad grants gave credit.
    assert!(lagged(&mut ws).await >= 1);
    let only = binary(&mut ws).await;
    assert!(ContextPacket::decode(&only).is_ok());
    assert!(next(&mut ws, Duration::from_millis(400)).await.is_none());
    drop(ws);
    ts.stop().await;
}

// ---- Video: paced PNG, newest frame only, under the smooth, sharp and thumb profiles ----

fn video_prov() -> Provenance {
    Provenance {
        source: SourceId("tone".to_string()),
        job: None,
        channel: None,
        span: Span {
            start_ns: Timestamp(0),
            end_ns: Timestamp(0),
        },
    }
}

fn video_stream(ts: &TestServer) -> StreamId {
    ts.node.bus().register(StreamKind::Video, video_prov())
}

fn gray_frame(id: &StreamId, width: u32, height: u32, fill: u8) -> Frame {
    Frame::new(
        id.clone(),
        video_prov(),
        Payload::Video {
            width,
            height,
            format: VideoFormat::Gray8,
            frame: Arc::from(vec![fill; (width * height) as usize]),
            part: None,
        },
    )
}

/// The PNG's width, height and first pixel byte.
fn decode_png(bytes: &[u8]) -> (u32, u32, u8) {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .unwrap();
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).unwrap();
    (info.width, info.height, buf[0])
}

/// A video envelope's width, height and first pixel, after checking that the header names
/// a PNG body of that size.
fn png_envelope(bytes: &[u8]) -> (u32, u32, u8) {
    let (header, body) = parse_envelope(bytes).unwrap();
    assert_eq!(header.kind, StreamKind::Video);
    assert_eq!(header.payload["format"], "png");
    assert_eq!(header.payload["bytes"].as_u64(), Some(body.len() as u64));
    assert_eq!(&body[..4], b"\x89PNG");
    let (w, h, first) = decode_png(&body);
    assert_eq!(header.payload["width"].as_u64(), Some(u64::from(w)));
    assert_eq!(header.payload["height"].as_u64(), Some(u64::from(h)));
    (w, h, first)
}

/// The status and body of an upgrade the server refuses.
async fn refused(ts: &TestServer, id: &str, query: &str) -> (u16, String) {
    match connect(ts, id, query).await {
        Err(WsError::Http(resp)) => (
            resp.status().as_u16(),
            String::from_utf8_lossy(resp.body().as_deref().unwrap_or_default()).into_owned(),
        ),
        Err(e) => panic!("expected an HTTP refusal, got {e}"),
        Ok(_) => panic!("expected an HTTP refusal, got an open socket"),
    }
}

#[tokio::test]
async fn a_video_frame_arrives_as_a_png_envelope_under_smooth() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    // No `video=`: a video stream in binary mode is smooth.
    let mut ws = connect(&ts, &id.0, "?format=binary").await.unwrap();
    credit(&mut ws, 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    ts.node.bus().publish(gray_frame(&id, 720, 288, 77));
    let bytes = binary(&mut ws).await;
    let (header, _) = parse_envelope(&bytes).unwrap();
    assert_eq!(header.stream, id);
    // Every line of the field: it is already anamorphic.
    assert_eq!(png_envelope(&bytes), (360, 288, 77));
    assert_eq!(ts.stats.get().video_frames_sent, 1);
    drop(ws);
    ts.stop().await;
}

#[tokio::test]
async fn a_slow_video_subscriber_gets_the_newest_frame_not_a_backlog() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let mut ws = connect(&ts, &id.0, "?format=binary&video=smooth")
        .await
        .unwrap();
    credit(&mut ws, 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    ts.node.bus().publish(gray_frame(&id, 720, 288, 0));
    assert_eq!(png_envelope(&binary(&mut ws).await).2, 0);
    // The credit is spent: 19 more frames wait in one slot, each replacing the last.
    for i in 1..20u8 {
        ts.node.bus().publish(gray_frame(&id, 720, 288, i));
    }
    assert!(next(&mut ws, Duration::from_millis(300)).await.is_none());
    credit(&mut ws, 1).await;
    let (missed, bytes) = binary_after_lag(&mut ws).await;
    assert!(missed >= 18, "missed {missed}");
    assert_eq!(png_envelope(&bytes).2, 19);
    assert!(next(&mut ws, Duration::from_millis(300)).await.is_none());
    let stats = ts.stats.get();
    assert!(stats.video_frames_skipped >= 18, "{stats:?}");
    assert_eq!(stats.video_frames_sent, 2);
    drop(ws);
    ts.stop().await;
}

#[tokio::test]
async fn sharp_sends_full_width_at_most_five_a_second() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let mut ws = connect(&ts, &id.0, "?format=binary&video=sharp")
        .await
        .unwrap();
    credit(&mut ws, 100).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let feeder = tokio::spawn({
        let (node, id) = (ts.node.clone(), id.clone());
        async move {
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            for i in 0..50u8 {
                tick.tick().await;
                node.bus().publish(gray_frame(&id, 720, 288, i));
            }
        }
    });
    let mut widths = Vec::new();
    while let Some(m) = next(&mut ws, Duration::from_millis(500)).await {
        if let Message::Binary(b) = m {
            widths.push(png_envelope(&b).0);
        }
    }
    feeder.await.unwrap();
    eprintln!("sharp sent {} frames", widths.len());
    assert!((4..=7).contains(&widths.len()), "sent {}", widths.len());
    assert!(widths.iter().all(|&w| w == 720), "{widths:?}");
    drop(ws);
    ts.stop().await;
}

#[tokio::test]
async fn thumb_is_120_wide() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let mut ws = connect(&ts, &id.0, "?format=binary&video=thumb")
        .await
        .unwrap();
    credit(&mut ws, 1).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    ts.node.bus().publish(gray_frame(&id, 720, 288, 200));
    assert_eq!(png_envelope(&binary(&mut ws).await), (120, 96, 200));
    drop(ws);
    ts.stop().await;
}

#[tokio::test]
async fn video_on_an_audio_stream_is_400() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = ts.node.bus().register(StreamKind::Audio, video_prov());
    let (status, body) = refused(&ts, &id.0, "?format=binary&video=sharp").await;
    assert_eq!(status, 400);
    assert!(body.contains("video= applies to a video stream"), "{body}");
    ts.stop().await;
}

#[tokio::test]
async fn an_unknown_profile_is_400() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let (status, body) = refused(&ts, &id.0, "?format=binary&video=crisp").await;
    assert_eq!(status, 400);
    assert!(
        body.contains("video must be smooth, sharp or thumb"),
        "{body}"
    );
    ts.stop().await;
}

#[tokio::test]
async fn text_mode_ignores_video() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = ts.node.bus().register(StreamKind::Audio, video_prov());
    let mut ws = connect(&ts, &id.0, "?format=text&video=crisp")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    ts.node.bus().publish(Frame::new(
        id.clone(),
        video_prov(),
        Payload::Audio {
            sample_rate_hz: Hz(48_000),
            channels: 1,
            samples: Arc::from(vec![0.0f32; 4]),
        },
    ));
    match next(&mut ws, Duration::from_secs(5)).await {
        Some(Message::Text(t)) => match serde_json::from_str(&t).unwrap() {
            WsMessage::Frame(f) => assert_eq!(f.kind, StreamKind::Audio),
            other => panic!("expected a frame, got {other:?}"),
        },
        other => panic!("expected a text frame, got {other:?}"),
    }
    drop(ws);
    ts.stop().await;
}

#[tokio::test]
async fn an_unencodable_frame_counts_as_missed() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let mut ws = connect(&ts, &id.0, "?format=binary").await.unwrap();
    credit(&mut ws, 2).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    // A png body passes the bus's check at any length, but no envelope holds one over
    // MAX_BODY.
    ts.node.bus().publish(Frame::new(
        id.clone(),
        video_prov(),
        Payload::Video {
            width: 64,
            height: 64,
            format: VideoFormat::Png,
            frame: Arc::from(vec![0u8; zeta_vrt::envelope::MAX_BODY + 1]),
            part: None,
        },
    ));
    tokio::time::sleep(Duration::from_millis(300)).await;
    ts.node.bus().publish(gray_frame(&id, 16, 8, 9));
    let (missed, bytes) = binary_after_lag(&mut ws).await;
    assert_eq!(missed, 1);
    assert_eq!(png_envelope(&bytes), (16, 8, 9));
    assert_eq!(ts.stats.get().video_frames_sent, 1);
    assert_eq!(ts.stats.get().video_frames_skipped, 1);
    drop(ws);
    ts.stop().await;
}

/// One piece of a compressed stream: its body is `n` (4 bytes, little-endian), its span
/// 40 ms from `n × 40` ms.
fn piece(id: &StreamId, part: VideoPart, n: u32) -> Frame {
    let start = u64::from(n) * 40_000_000;
    Frame::new(
        id.clone(),
        Provenance {
            span: Span {
                start_ns: Timestamp(start),
                end_ns: Timestamp(start + 40_000_000),
            },
            ..video_prov()
        },
        Payload::Video {
            width: 640,
            height: 360,
            format: VideoFormat::Fmp4,
            frame: Arc::from(n.to_le_bytes().to_vec()),
            part: Some(part),
        },
    )
}

fn init_part() -> VideoPart {
    VideoPart::Init {
        mime: "video/mp4; codecs=\"avc1.64001f\"".to_string(),
        generation: 0,
    }
}

/// A key every 25 pieces, from piece 1.
fn nth_part(n: u32) -> VideoPart {
    if n % 25 == 1 {
        VideoPart::KEY
    } else {
        VideoPart::Delta
    }
}

/// A piece's part (`init`, `key`, `delta`) and number, after checking its header.
fn piece_of(bytes: &[u8]) -> (String, u32) {
    let (header, body) = parse_envelope(bytes).unwrap();
    assert_eq!(header.payload["format"], "fmp4");
    let part = header.payload["part"].as_str().unwrap().to_string();
    if part == "init" {
        assert_eq!(header.payload["mime"], "video/mp4; codecs=\"avc1.64001f\"");
    }
    (part, u32::from_le_bytes(body[..4].try_into().unwrap()))
}

/// The next message as `("lagged", missed)` or a piece's `(part, n)`.
async fn next_piece(ws: &mut Ws) -> (String, u64) {
    match next(ws, Duration::from_secs(5)).await {
        Some(Message::Binary(b)) => {
            let (part, n) = piece_of(&b);
            (part, u64::from(n))
        }
        Some(Message::Text(t)) => match serde_json::from_str(&t).unwrap() {
            WsMessage::Lagged { missed } => ("lagged".to_string(), missed),
            other => panic!("expected lagged, got {other:?}"),
        },
        other => panic!("expected a message, got {other:?}"),
    }
}

fn pieces(names: &[(&str, u64)]) -> Vec<(String, u64)> {
    names.iter().map(|(p, n)| (p.to_string(), *n)).collect()
}

#[tokio::test]
async fn a_late_client_gets_the_init_then_starts_at_a_key() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let bus = ts.node.bus();
    bus.publish(piece(&id, init_part(), 0));
    bus.publish(piece(&id, VideoPart::KEY, 1));
    bus.publish(piece(&id, VideoPart::Delta, 2));
    let mut ws = connect(&ts, &id.0, "?format=binary").await.unwrap();
    credit(&mut ws, 10).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    // A delta needs what came before it: the client starts at the next key.
    bus.publish(piece(&id, VideoPart::Delta, 3));
    bus.publish(piece(&id, VideoPart::KEY, 4));
    bus.publish(piece(&id, VideoPart::Delta, 5));
    let mut got = Vec::new();
    for _ in 0..3 {
        got.push(next_piece(&mut ws).await);
    }
    assert_eq!(got, pieces(&[("init", 0), ("key", 4), ("delta", 5)]));
    assert!(next(&mut ws, Duration::from_millis(300)).await.is_none());
    drop(ws);
    ts.stop().await;
}

#[tokio::test]
async fn fragments_arrive_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let mut ws = connect(&ts, &id.0, "?format=binary&video=smooth")
        .await
        .unwrap();
    credit(&mut ws, 200).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let bus = ts.node.bus();
    bus.publish(piece(&id, init_part(), 0));
    // 100 pieces published faster than a picture rate: none is dropped, as a whole
    // picture would be when a newer one came.
    for n in 1..=100u32 {
        bus.publish(piece(&id, nth_part(n), n));
        if n % 10 == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    assert_eq!(next_piece(&mut ws).await, ("init".to_string(), 0));
    for n in 1..=100u64 {
        let (part, got) = next_piece(&mut ws).await;
        assert_eq!(got, n, "{part}");
        assert_eq!(part, if n % 25 == 1 { "key" } else { "delta" });
    }
    assert!(next(&mut ws, Duration::from_millis(300)).await.is_none());
    assert_eq!(ts.stats.get().video_frames_sent, 101);
    drop(ws);
    ts.stop().await;
}

#[tokio::test]
async fn a_stalled_client_is_skipped_to_a_key_and_told() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let mut ws = connect(&ts, &id.0, "?format=binary").await.unwrap();
    credit(&mut ws, 2).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let bus = ts.node.bus();
    bus.publish(piece(&id, init_part(), 0));
    bus.publish(piece(&id, VideoPart::KEY, 1));
    assert_eq!(next_piece(&mut ws).await, ("init".to_string(), 0));
    assert_eq!(next_piece(&mut ws).await, ("key".to_string(), 1));
    // No credit for three seconds of pictures (40 ms each): the queue is let go past two
    // seconds and taken up again at a key.
    for n in 2..=76u32 {
        bus.publish(piece(&id, nth_part(n), n));
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    credit(&mut ws, 100).await;
    let (lagged, missed) = next_piece(&mut ws).await;
    assert_eq!(lagged, "lagged");
    let (init, _) = next_piece(&mut ws).await;
    assert_eq!(init, "init");
    let (key, from) = next_piece(&mut ws).await;
    assert_eq!(key, "key");
    assert!(from % 25 == 1 && from > 1, "went on from {from}");
    // What was skipped is told: every piece before the key it went on from.
    assert_eq!(missed, from - 2, "missed {missed}, went on from {from}");
    let mut last = from;
    while let Some(Message::Binary(b)) = next(&mut ws, Duration::from_millis(300)).await {
        let (_, n) = piece_of(&b);
        assert_eq!(u64::from(n), last + 1);
        last = u64::from(n);
    }
    assert_eq!(last, 76);
    drop(ws);
    ts.stop().await;
}

/// A piece of `len` bytes, its first four `n` (as [`piece`], larger).
fn big_piece(id: &StreamId, part: VideoPart, n: u32, len: usize) -> Frame {
    let mut f = piece(id, part, n);
    if let Payload::Video { frame, .. } = &mut f.payload {
        let mut body = n.to_le_bytes().to_vec();
        body.resize(len, 0);
        *frame = Arc::from(body);
    }
    f
}

/// A socket to `id` whose own receive buffer is small, so what the client has not read
/// stays at the server's end instead of in its kernel.
async fn connect_small(ts: &TestServer, id: &str, query: &str) -> Ws {
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(64 * 1024).unwrap();
    let stream = socket.connect(ts.addr).await.unwrap();
    let mut req = format!("ws://{}/stream/{id}{query}", ts.addr)
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert("authorization", BEARER.parse().unwrap());
    let (ws, _) = tokio_tungstenite::client_async(req, MaybeTlsStream::Plain(stream))
        .await
        .unwrap();
    ws
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_on_a_slow_link_is_skipped_to_a_key() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let mut ws = connect_small(&ts, &id.0, "?format=binary").await;
    // Ample credit: only the link is slow.
    credit(&mut ws, 4000).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    // 25 pieces a second of 256 kB each for 8 s, a key every 25: the client reads one
    // message every 150 ms, a sixth of that.
    let newest = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let feeder = tokio::spawn({
        let (node, id, newest) = (ts.node.clone(), id.clone(), newest.clone());
        async move {
            let mut tick = tokio::time::interval(Duration::from_millis(40));
            node.bus().publish(big_piece(&id, init_part(), 0, 1000));
            for n in 1..=200u32 {
                tick.tick().await;
                node.bus()
                    .publish(big_piece(&id, nth_part(n), n, 256 * 1024));
                newest.store(u64::from(n), std::sync::atomic::Ordering::SeqCst);
            }
        }
    });
    let start = std::time::Instant::now();
    let mut told = None;
    let mut worst = 0u64;
    let mut after_lag = Vec::new();
    while !feeder.is_finished() {
        let Some(m) = next(&mut ws, Duration::from_secs(5)).await else {
            break;
        };
        match m {
            Message::Binary(b) => {
                let (part, n) = piece_of(&b);
                let behind = newest
                    .load(std::sync::atomic::Ordering::SeqCst)
                    .saturating_sub(u64::from(n));
                if part != "init" {
                    worst = worst.max(behind);
                }
                if told.is_some() && after_lag.len() < 2 {
                    after_lag.push(part);
                }
            }
            Message::Text(t) => {
                if let WsMessage::Lagged { .. } = serde_json::from_str(&t).unwrap() {
                    told.get_or_insert(start.elapsed());
                }
            }
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    feeder.abort();
    let told = told.expect("the slow client is told it lagged");
    eprintln!(
        "told after {told:?}; worst {} ms behind the newest published",
        worst * 40
    );
    // What the client is behind by is what the node holds for it (at most two seconds of
    // pieces) and what the two kernels' socket buffers hold, which the node cannot see: the
    // send buffer grows to `net.ipv4.tcp_wmem`'s largest (this host's setting; 16 MiB, about
    // 1.5 s of these pieces, where this bound was set), so the bound below depends on it.
    // Before the fix nothing let go until the bus lagged (256 pieces, ten seconds), and the
    // client was never told within the run.
    assert!(told < Duration::from_secs(6), "told only after {told:?}");
    assert_eq!(after_lag, ["init", "key"]);
    assert!(
        worst * 40 <= 4_500,
        "a piece {} ms behind the newest",
        worst * 40
    );
    drop(ws);
    ts.stop().await;
}

#[tokio::test]
async fn a_lag_before_the_first_init_still_starts_on_one() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let mut ws = connect(&ts, &id.0, "?format=binary").await.unwrap();
    credit(&mut ws, 1000).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    // More than the bus holds, at once, while the socket's task cannot run: its receiver
    // loses the oldest, the stream's init and first key among them.
    let bus = ts.node.bus();
    bus.publish(piece(&id, init_part(), 0));
    bus.publish(piece(&id, VideoPart::KEY, 1));
    for n in 2..300u32 {
        bus.publish(piece(&id, VideoPart::Delta, n));
    }
    bus.publish(piece(&id, VideoPart::KEY, 300));
    bus.publish(piece(&id, VideoPart::Delta, 301));
    let (lagged, missed) = next_piece(&mut ws).await;
    assert_eq!(lagged, "lagged");
    assert!(missed > 0);
    assert_eq!(next_piece(&mut ws).await, ("init".to_string(), 0));
    assert_eq!(next_piece(&mut ws).await, ("key".to_string(), 300));
    assert_eq!(next_piece(&mut ws).await, ("delta".to_string(), 301));
    drop(ws);
    ts.stop().await;
}

#[tokio::test]
async fn a_stream_that_changes_to_jpeg_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let mut ws = connect(&ts, &id.0, "?format=binary").await.unwrap();
    credit(&mut ws, 10).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let bus = ts.node.bus();
    bus.publish(piece(&id, init_part(), 0));
    bus.publish(piece(&id, VideoPart::KEY, 1));
    assert_eq!(next_piece(&mut ws).await, ("init".to_string(), 0));
    assert_eq!(next_piece(&mut ws).await, ("key".to_string(), 1));
    // The same stream goes on as whole pictures.
    bus.publish(gray_frame(&id, 16, 8, 9));
    assert_eq!(png_envelope(&binary(&mut ws).await), (16, 8, 9));
    drop(ws);
    ts.stop().await;
}

#[tokio::test]
async fn a_text_socket_and_a_tail_start_with_the_kept_init() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    ts.node.bus().publish(piece(&id, init_part(), 0));
    let mut ws = connect(&ts, &id.0, "?format=text").await.unwrap();
    match next(&mut ws, Duration::from_secs(5)).await {
        Some(Message::Text(t)) => match serde_json::from_str(&t).unwrap() {
            WsMessage::Frame(f) => {
                assert_eq!(f.payload["part"], "init");
                assert_eq!(f.payload["mime"], "video/mp4; codecs=\"avc1.64001f\"");
            }
            other => panic!("expected a frame, got {other:?}"),
        },
        other => panic!("expected a text frame, got {other:?}"),
    }
    drop(ws);
    let op = Op::StreamTail {
        stream: id.clone(),
        max_frames: 2,
        timeout_ms: 200,
    };
    let tail = serde_json::to_value(ts.node.apply(op).await.unwrap()).unwrap();
    let frames = tail["value"]["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 1, "{tail}");
    assert_eq!(frames[0]["payload"]["part"], "init");
    ts.stop().await;
}

#[tokio::test]
async fn thumb_on_a_compressed_stream_is_closed_with_the_reason() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let reason = "this stream is compressed video; open the job's thumb stream";
    let closed = |m: Option<Message>| match m {
        Some(Message::Text(t)) => match serde_json::from_str(&t).unwrap() {
            WsMessage::Closed { reason } => reason,
            other => panic!("expected closed, got {other:?}"),
        },
        other => panic!("expected closed, got {other:?}"),
    };
    // A stream that has carried an init: closed at once.
    let id = video_stream(&ts);
    ts.node.bus().publish(piece(&id, init_part(), 0));
    let mut ws = connect(&ts, &id.0, "?format=binary&video=thumb")
        .await
        .unwrap();
    assert_eq!(closed(next(&mut ws, Duration::from_secs(5)).await), reason);
    // One that turns compressed while the thumb socket is open: closed then.
    let id = video_stream(&ts);
    let mut ws = connect(&ts, &id.0, "?format=binary&video=thumb")
        .await
        .unwrap();
    credit(&mut ws, 10).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    ts.node.bus().publish(piece(&id, init_part(), 0));
    assert_eq!(closed(next(&mut ws, Duration::from_secs(5)).await), reason);
    drop(ws);
    ts.stop().await;
}

/// The next message as a piece's `(part, n)`, `("lagged", missed)` or `("closed: <reason>",
/// 0)`.
async fn next_piece_or_closed(ws: &mut Ws) -> (String, u64) {
    match next(ws, Duration::from_secs(5)).await {
        Some(Message::Text(t)) => match serde_json::from_str(&t).unwrap() {
            WsMessage::Closed { reason } => (format!("closed: {reason}"), 0),
            WsMessage::Lagged { missed } => ("lagged".to_string(), missed),
            other => panic!("expected lagged or closed, got {other:?}"),
        },
        Some(Message::Binary(b)) => {
            let (part, n) = piece_of(&b);
            (part, u64::from(n))
        }
        other => panic!("expected a message, got {other:?}"),
    }
}

#[tokio::test]
async fn a_stream_that_ends_sends_what_it_holds_first() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let mut ws = connect(&ts, &id.0, "?format=binary").await.unwrap();
    credit(&mut ws, 100).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    // The last pieces and the stream's end, all while the socket's task cannot run: its
    // receiver holds them, the end after them.
    let bus = ts.node.bus();
    bus.publish(piece(&id, init_part(), 0));
    bus.publish(piece(&id, VideoPart::KEY, 1));
    for n in 2..=10u32 {
        bus.publish(piece(&id, VideoPart::Delta, n));
    }
    bus.unregister(&id);
    let mut got = Vec::new();
    for _ in 0..12 {
        got.push(next_piece_or_closed(&mut ws).await);
    }
    let mut want = vec![("init", 0), ("key", 1)];
    want.extend((2..=10).map(|n| ("delta", n)));
    want.push(("closed: stream ended", 0));
    assert_eq!(got, pieces(&want));
    drop(ws);
    ts.stop().await;
}

#[tokio::test]
async fn a_stream_that_ends_sends_what_it_holds_while_credit_lasts() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let mut ws = connect(&ts, &id.0, "?format=binary").await.unwrap();
    credit(&mut ws, 4).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let bus = ts.node.bus();
    bus.publish(piece(&id, init_part(), 0));
    bus.publish(piece(&id, VideoPart::KEY, 1));
    for n in 2..=10u32 {
        bus.publish(piece(&id, VideoPart::Delta, n));
    }
    bus.unregister(&id);
    let mut got = Vec::new();
    for _ in 0..5 {
        got.push(next_piece_or_closed(&mut ws).await);
    }
    // Four credits, four pieces; the rest would wait for credit the stream no longer earns.
    let want = [("init", 0), ("key", 1), ("delta", 2), ("delta", 3)];
    let mut want = pieces(&want);
    want.push(("closed: stream ended".to_string(), 0));
    assert_eq!(got, want);
    drop(ws);
    ts.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shutdown_is_not_held_by_a_client_taking_pieces() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let mut ws = connect_small(&ts, &id.0, "?format=binary").await;
    credit(&mut ws, 4000).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    // As a_client_on_a_slow_link_is_skipped_to_a_key: the client takes the pieces, but
    // slower than they come, so the socket always has one to send.
    let feeder = tokio::spawn({
        let (node, id) = (ts.node.clone(), id.clone());
        async move {
            let mut tick = tokio::time::interval(Duration::from_millis(40));
            node.bus().publish(big_piece(&id, init_part(), 0, 1000));
            for n in 1..=1000u32 {
                tick.tick().await;
                node.bus()
                    .publish(big_piece(&id, nth_part(n), n, 256 * 1024));
            }
        }
    });
    let reader = tokio::spawn(async move {
        while let Ok(Some(Ok(_))) = tokio::time::timeout(Duration::from_secs(20), ws.next()).await {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    });
    tokio::time::sleep(Duration::from_secs(2)).await;
    // The server waits for its stream sockets at most twice the send timeout (10 s); a
    // socket that sees the shutdown is closed in about one send.
    let start = std::time::Instant::now();
    ts.stop().await;
    let took = start.elapsed();
    feeder.abort();
    reader.abort();
    eprintln!("the shutdown took {took:?}");
    assert!(took < Duration::from_secs(4), "the shutdown took {took:?}");
}

/// A piece of generation `g` (an init of it, or a key), body `n`.
fn of_generation(id: &StreamId, g: u64, init: bool, n: u32) -> Frame {
    let part = if init {
        VideoPart::Init {
            mime: "video/mp4; codecs=\"avc1.64001f\"".to_string(),
            generation: g,
        }
    } else {
        VideoPart::Key { generation: g }
    };
    piece(id, part, n)
}

/// The next message: `("lagged", missed)`, or a piece's part, number and generation (0 when
/// it carries none).
async fn next_generation(ws: &mut Ws) -> (String, u64, u64) {
    match next(ws, Duration::from_secs(5)).await {
        Some(Message::Binary(b)) => {
            let (header, body) = parse_envelope(&b).unwrap();
            let part = header.payload["part"].as_str().unwrap().to_string();
            let generation = header.payload["generation"].as_u64().unwrap_or(0);
            let n = u32::from_le_bytes(body[..4].try_into().unwrap());
            (part, u64::from(n), generation)
        }
        Some(Message::Text(t)) => match serde_json::from_str(&t).unwrap() {
            WsMessage::Lagged { missed } => ("lagged".to_string(), missed, 0),
            other => panic!("expected lagged, got {other:?}"),
        },
        other => panic!("expected a message, got {other:?}"),
    }
}

/// After a lag across a change of program (the new program's init lost with the oldest
/// frames), the socket goes on from the new program's key with the new program's init (the
/// bus keeps it), not the old one it still holds: never an init of one generation before a
/// key of another.
#[tokio::test]
async fn after_a_lag_each_key_gets_the_init_of_its_own_generation() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let mut ws = connect(&ts, &id.0, "?format=binary").await.unwrap();
    credit(&mut ws, 2000).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let bus = ts.node.bus();
    // Generation 1 starts while the socket reads.
    bus.publish(of_generation(&id, 1, true, 0));
    bus.publish(of_generation(&id, 1, false, 1));
    assert_eq!(next_generation(&mut ws).await, ("init".into(), 0, 1));
    assert_eq!(next_generation(&mut ws).await, ("key".into(), 1, 1));
    // Then, at once and more than the bus holds: generation 1's deltas, generation 2's
    // init and first key (lost with the oldest), and generation 2's pieces after them.
    for n in 2..50u32 {
        bus.publish(piece(&id, VideoPart::Delta, n));
    }
    bus.publish(of_generation(&id, 2, true, 50));
    bus.publish(of_generation(&id, 2, false, 51));
    for n in 52..400u32 {
        bus.publish(piece(&id, VideoPart::Delta, n));
    }
    bus.publish(of_generation(&id, 2, false, 400));
    bus.publish(piece(&id, VideoPart::Delta, 401));
    let (lagged, missed, _) = next_generation(&mut ws).await;
    assert_eq!(lagged, "lagged");
    assert!(missed > 0);
    assert_eq!(next_generation(&mut ws).await, ("init".into(), 50, 2));
    assert_eq!(next_generation(&mut ws).await, ("key".into(), 400, 2));
    assert_eq!(next_generation(&mut ws).await, ("delta".into(), 401, 0));
    drop(ws);
    ts.stop().await;
}

/// A key whose own init the socket never had (it joined during a newer program, the older
/// one's key still on the bus) is let go: the socket waits for one it can give an init.
#[tokio::test]
async fn a_key_without_its_generations_init_is_let_go() {
    let dir = tempfile::tempdir().unwrap();
    let ts = spawn(dir.path()).await;
    let id = video_stream(&ts);
    let bus = ts.node.bus();
    // Generation 2's init is the one kept when the socket opens.
    bus.publish(of_generation(&id, 2, true, 0));
    let mut ws = connect(&ts, &id.0, "?format=binary").await.unwrap();
    credit(&mut ws, 100).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    bus.publish(of_generation(&id, 1, false, 1));
    bus.publish(piece(&id, VideoPart::Delta, 2));
    bus.publish(of_generation(&id, 2, false, 3));
    assert_eq!(next_generation(&mut ws).await, ("init".into(), 0, 2));
    assert_eq!(next_generation(&mut ws).await, ("key".into(), 3, 2));
    drop(ws);
    ts.stop().await;
}
