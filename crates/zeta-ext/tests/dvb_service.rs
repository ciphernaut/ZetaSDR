//! A synthetic multiplex through the service filter and the installed AV decoder.
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use zeta_core::stage::{Stage, StageContext};
use zeta_core::stream::{Frame, Payload, StreamBus, TransportContainer, VideoFormat};
use zeta_core::ts_service::TsServiceStage;
use zeta_core::types::{Provenance, SourceId, Span, StreamKind, Timestamp};
use zeta_ext::av_decode::AvDecodeStage;

#[tokio::test]
async fn service_decodes_moving_pictures_and_audible_samples() {
    if zeta_ext::proc::find_handler(&["ffmpeg".into()]).is_none() {
        eprintln!("skipped: ffmpeg is not installed");
        return;
    }
    let bus = Arc::new(StreamBus::new(512));
    let source = SourceId("tv-test".into());
    let prov = Provenance {
        source: source.clone(),
        job: None,
        channel: None,
        span: Span {
            start_ns: Timestamp(0),
            end_ns: Timestamp(0),
        },
    };
    let register = |k| bus.register(k, prov.clone());
    let mux = register(StreamKind::Ts);
    let single = register(StreamKind::Ts);
    let picture = register(StreamKind::Video);
    let sound = register(StreamKind::Audio);
    let mut frames = bus.subscribe(&picture).unwrap();
    let mut pcm = bus.subscribe(&sound).unwrap();
    let filter_rx = bus.subscribe(&mux).unwrap();
    let decoder_rx = bus.subscribe(&single).unwrap();
    let stop = CancellationToken::new();
    let (sender, out, ctx, cancel) = (
        bus.clone(),
        single.clone(),
        StageContext::new(source.clone()),
        stop.clone(),
    );
    let filter = tokio::spawn(async move {
        TsServiceStage::default()
            .run(
                serde_json::json!({"service":1}),
                vec![filter_rx],
                vec![out],
                sender,
                cancel,
                ctx,
            )
            .await
    });
    let args = serde_json::json!({"service":1,"name":"ZETA TEST 1","video":true,"audio_pid":257,"picture":null});
    let (sender, ctx, cancel) = (bus.clone(), StageContext::new(source), stop.clone());
    let outputs = vec![picture, sound, register(StreamKind::Event)];
    let decoder = tokio::spawn(async move {
        AvDecodeStage::default()
            .run(args, vec![decoder_rx], outputs, sender, cancel, ctx)
            .await
    });
    for bytes in include_bytes!("../../../modes/fixtures/tv-test.ts").chunks(188 * 50) {
        bus.publish(Frame::new(
            mux.clone(),
            prov.clone(),
            Payload::Ts {
                container: TransportContainer::Mpegts,
                gap: false,
                data: Arc::from(bytes),
            },
        ));
    }
    bus.unregister(&mux);
    tokio::time::timeout(Duration::from_secs(5), filter)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    bus.unregister(&single);
    tokio::time::timeout(Duration::from_secs(10), decoder)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let mut pictures = Vec::new();
    while let Ok(frame) = frames.try_recv() {
        let Payload::Video {
            width,
            format,
            frame,
            ..
        } = frame.payload
        else {
            panic!("expected picture");
        };
        assert_eq!(width, 640);
        assert_eq!(format, VideoFormat::Jpeg);
        assert!(frame.starts_with(&[0xff, 0xd8]));
        pictures.push(frame);
    }
    assert!(pictures.len() > 25 && pictures.windows(2).any(|p| p[0] != p[1]));
    assert!(std::iter::from_fn(||pcm.try_recv().ok()).any(|frame|matches!(frame.payload,Payload::Audio{samples,..} if samples.iter().any(|s|s.abs()>0.1))));
}
