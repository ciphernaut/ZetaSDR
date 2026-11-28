//! Typed stream bus: every output stream, with provenance, between stages, jobs and clients.
//!
//! Each source may have a feed: an event stream that `publish` fans every other event frame of
//! that source into, provenance (and so the job) intact; `register_unfed` streams stay out of it.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::port::IqBlock;
use crate::types::{Hz, Provenance, SourceId, Span, StreamId, StreamKind, Timestamp};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TransportContainer {
    Mpegts,
}

#[derive(Clone, Debug)]
pub enum Payload {
    Iq(IqBlock),
    /// PCM audio. `samples` is interleaved (`frames × channels` values); `channels` is at
    /// least 1, and the bus refuses a frame that says 0.
    Audio {
        sample_rate_hz: Hz,
        channels: u16,
        samples: Arc<[f32]>,
    },
    /// One image. `frame` holds `width × height × 3` bytes for `rgb8`, `width × height` for
    /// `gray8`, or a PNG file (any non-zero length) for `png`; the bus refuses a frame whose
    /// body does not fit (see [`VideoFormat::check_body`]). `part` is which piece of a
    /// compressed stream the frame is (see [`VideoPart`]); `None` for a picture whole in
    /// itself.
    Video {
        width: u32,
        height: u32,
        format: VideoFormat,
        frame: Arc<[u8]>,
        part: Option<VideoPart>,
    },
    Ts {
        container: TransportContainer,
        gap: bool,
        data: Arc<[u8]>,
    },
    Text(String),
    Event(serde_json::Value),
    Sink(IqBlock),
    /// One link-layer packet: `data` is the packet as `link_type` frames it. The bus refuses
    /// an empty one.
    Packet {
        link_type: LinkType,
        data: Arc<[u8]>,
    },
}

/// The link-layer framing of a [`Payload::Packet`], by its pcap LINKTYPE number.
///
/// The common numbers have names; any other registered number is `Other(n)`, and
/// `Other` never holds a number that has a name (see [`LinkType::from_number`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", try_from = "LinkTypeWire")]
pub enum LinkType {
    /// AX.25 with a KISS port byte in front (LINKTYPE_AX25_KISS, 202).
    Ax25Kiss,
    /// A private link type (LINKTYPE_USER0, 147).
    User0,
    /// A raw IPv4 or IPv6 packet (LINKTYPE_RAW, 101).
    RawIp,
    /// Bare AX.25, no KISS byte (LINKTYPE_AX25, 3).
    Ax25,
    /// A private link type for Mode S frames (LINKTYPE_USER1, 148).
    ModeS,
    /// Any other link-layer number, as written.
    Other(u16),
}

/// The serde shape [`LinkType`] reads, so `other` can be checked.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum LinkTypeWire {
    Ax25Kiss,
    User0,
    RawIp,
    Ax25,
    ModeS,
    Other(u16),
}

impl TryFrom<LinkTypeWire> for LinkType {
    type Error = String;

    fn try_from(w: LinkTypeWire) -> Result<Self, String> {
        Ok(match w {
            LinkTypeWire::Ax25Kiss => LinkType::Ax25Kiss,
            LinkTypeWire::User0 => LinkType::User0,
            LinkTypeWire::RawIp => LinkType::RawIp,
            LinkTypeWire::Ax25 => LinkType::Ax25,
            LinkTypeWire::ModeS => LinkType::ModeS,
            LinkTypeWire::Other(n) => match LinkType::from_number(n) {
                LinkType::Other(_) => LinkType::Other(n),
                named => return Err(format!("link type {n} has a name: use {named:?}")),
            },
        })
    }
}

impl LinkType {
    /// The registered pcap LINKTYPE number.
    pub fn number(self) -> u16 {
        match self {
            LinkType::Ax25Kiss => 202,
            LinkType::User0 => 147,
            LinkType::RawIp => 101,
            LinkType::Ax25 => 3,
            LinkType::ModeS => 148,
            LinkType::Other(n) => n,
        }
    }

    /// The link type for a LINKTYPE number: a named one when `n` is one, else `Other(n)`.
    pub fn from_number(n: u16) -> LinkType {
        match n {
            202 => LinkType::Ax25Kiss,
            147 => LinkType::User0,
            101 => LinkType::RawIp,
            3 => LinkType::Ax25,
            148 => LinkType::ModeS,
            n => LinkType::Other(n),
        }
    }
}

/// Which piece of a compressed video stream a [`Payload::Video`] frame is: written into
/// the frame's summary as `"part"` (with `"mime"` beside it on `init`, and `"generation"`
/// on `init` and `key` when it is not 0).
///
/// A stream's pieces can come from one program after another (a restart, a change of step
/// or row), each with its own init: `generation` numbers them, the init and every key piece
/// after it carrying the same one, so a key is always given the init of its own generation
/// (one from another program would not decode it). A delta follows its key. 0 is a stream
/// that numbers none (as frames made before the number was carried).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", tag = "part")]
pub enum VideoPart {
    /// The initialisation segment, which a player needs before any fragment; `mime` is
    /// the type with codecs a browser's player takes (`video/mp4; codecs="avc1.64001f"`).
    Init {
        mime: String,
        #[serde(default, skip_serializing_if = "is_zero")]
        generation: u64,
    },
    /// A fragment that starts with a key picture: a player can begin here, after the init
    /// of the same generation.
    Key {
        #[serde(default, skip_serializing_if = "is_zero")]
        generation: u64,
    },
    /// A fragment that needs the ones before it, back to a key one.
    Delta,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl VideoPart {
    /// A key piece of a stream that numbers no generations.
    pub const KEY: VideoPart = VideoPart::Key { generation: 0 };

    /// Whether it is a key piece.
    pub fn is_key(&self) -> bool {
        matches!(self, VideoPart::Key { .. })
    }

    /// Whether it is an init.
    pub fn is_init(&self) -> bool {
        matches!(self, VideoPart::Init { .. })
    }

    /// The generation an init or a key piece carries; `None` for a delta.
    pub fn generation(&self) -> Option<u64> {
        match self {
            VideoPart::Init { generation, .. } | VideoPart::Key { generation } => Some(*generation),
            VideoPart::Delta => None,
        }
    }
}

/// How a [`Payload::Video`] frame's bytes are laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VideoFormat {
    /// Row-major, 3 bytes per pixel.
    Rgb8,
    /// Row-major, 1 byte per pixel.
    Gray8,
    /// A PNG file; the header's dimensions are the frame's.
    Png,
    /// A JPEG file; the header's dimensions are the frame's.
    Jpeg,
    /// A piece of fragmented MP4 (see [`VideoPart`]): an initialisation segment or one
    /// fragment of compressed pictures, `width × height` being the pictures' size.
    Fmp4,
}

impl VideoFormat {
    /// The wire name: `rgb8`, `gray8`, `png`, `jpeg` or `fmp4`.
    pub fn name(self) -> &'static str {
        match self {
            VideoFormat::Rgb8 => "rgb8",
            VideoFormat::Gray8 => "gray8",
            VideoFormat::Png => "png",
            VideoFormat::Jpeg => "jpeg",
            VideoFormat::Fmp4 => "fmp4",
        }
    }

    /// Check that a body of `len` bytes fits `width × height` in this format: exactly
    /// `width × height × 3` (rgb8) or `width × height` (gray8), any non-zero length for png,
    /// jpeg and fmp4.
    pub fn check_body(self, width: u32, height: u32, len: usize) -> Result<(), String> {
        let pixels = u64::from(width) * u64::from(height);
        let want = match self {
            VideoFormat::Rgb8 => pixels * 3,
            VideoFormat::Gray8 => pixels,
            VideoFormat::Png | VideoFormat::Jpeg | VideoFormat::Fmp4 => {
                return if len > 0 {
                    Ok(())
                } else {
                    Err(format!("{} video frame has an empty body", self.name()))
                };
            }
        };
        if len as u64 == want {
            Ok(())
        } else {
            Err(format!(
                "{} video frame of {width}x{height} needs a {want}-byte body, got {len}",
                self.name()
            ))
        }
    }
}

impl Payload {
    pub fn kind(&self) -> StreamKind {
        match self {
            Payload::Iq(_) => StreamKind::Iq,
            Payload::Audio { .. } => StreamKind::Audio,
            Payload::Video { .. } => StreamKind::Video,
            Payload::Ts { .. } => StreamKind::Ts,
            Payload::Text(_) => StreamKind::Text,
            Payload::Event(_) => StreamKind::Event,
            Payload::Sink(_) => StreamKind::Sink,
            Payload::Packet { .. } => StreamKind::Packet,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub stream: StreamId,
    pub kind: StreamKind,
    pub provenance: Provenance,
    pub payload: Payload,
}

impl Frame {
    /// Build a frame whose `kind` is derived from its payload.
    pub fn new(stream: StreamId, provenance: Provenance, payload: Payload) -> Self {
        Self {
            stream,
            kind: payload.kind(),
            provenance,
            payload,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields, transform = require_role)]
pub struct StreamInfo {
    pub id: StreamId,
    pub kind: StreamKind,
    pub provenance: Provenance,
    /// What the stream is for when it is not what its kind says: `composite` marks a video
    /// demodulator's `audio` stream, which is not for ears. `None` for an ordinary stream.
    /// Always written (`null` when none), so the published schema can require it.
    #[serde(default)]
    #[schemars(schema_with = "crate::types::nullable::<String>")]
    pub role: Option<String>,
}

/// Schemars leaves a serde-defaulted field out of `required`; `role` is always written, so
/// the published schema requires it.
fn require_role(schema: &mut schemars::Schema) {
    if let Some(req) = schema
        .ensure_object()
        .entry("required")
        .or_insert_with(|| serde_json::json!([]))
        .as_array_mut()
        && !req.iter().any(|r| r == "role")
    {
        req.push("role".into());
    }
}

pub struct StreamBus {
    capacity: usize,
    dropped: AtomicU64,
    streams: RwLock<HashMap<StreamId, (StreamInfo, broadcast::Sender<Frame>)>>,
    feeds: RwLock<HashMap<SourceId, StreamId>>,
    unfed: RwLock<HashSet<StreamId>>,
    /// Each compressed video stream's newest `init` frame, given first to a new subscriber
    /// ([`StreamBus::subscribe_with_init`]); nothing else is kept.
    inits: RwLock<HashMap<StreamId, Frame>>,
}

impl StreamBus {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            dropped: AtomicU64::new(0),
            streams: RwLock::new(HashMap::new()),
            feeds: RwLock::new(HashMap::new()),
            unfed: RwLock::new(HashSet::new()),
            inits: RwLock::new(HashMap::new()),
        }
    }

    /// The source's event feed, registered on first call; later calls answer the same id.
    pub fn register_feed(&self, source: &SourceId) -> StreamId {
        let mut feeds = self.feeds.write().unwrap();
        if let Some(id) = feeds.get(source) {
            return id.clone();
        }
        let id = self.register(
            StreamKind::Event,
            Provenance {
                source: source.clone(),
                job: None,
                channel: None,
                span: Span {
                    start_ns: Timestamp(0),
                    end_ns: Timestamp(0),
                },
            },
        );
        feeds.insert(source.clone(), id.clone());
        id
    }

    pub fn feed_of(&self, source: &SourceId) -> Option<StreamId> {
        self.feeds.read().unwrap().get(source).cloned()
    }

    /// As [`StreamBus::register`], but the stream's frames stay out of its source's feed.
    pub fn register_unfed(&self, kind: StreamKind, provenance: Provenance) -> StreamId {
        let id = self.register(kind, provenance);
        self.unfed.write().unwrap().insert(id.clone());
        id
    }

    pub fn register(&self, kind: StreamKind, provenance: Provenance) -> StreamId {
        self.register_with_role(kind, provenance, None)
    }

    /// As [`StreamBus::register`], with the stream's `role` (see [`StreamInfo::role`]).
    pub fn register_with_role(
        &self,
        kind: StreamKind,
        provenance: Provenance,
        role: Option<&str>,
    ) -> StreamId {
        let id = StreamId::new();
        let (tx, _) = broadcast::channel(self.capacity);
        let info = StreamInfo {
            id: id.clone(),
            kind,
            provenance,
            role: role.map(str::to_string),
        };
        self.streams.write().unwrap().insert(id.clone(), (info, tx));
        id
    }

    /// Publish to subscribers. Frames for unregistered streams and sends with
    /// no subscribers are dropped silently; frames whose kind differs from the
    /// registered stream's are dropped and counted in [`StreamBus::dropped`], as is a video
    /// frame whose `part` does not go with its format (an `fmp4` frame has one, no other
    /// does). An `init` frame is kept as the stream's newest, and a video frame of another
    /// format forgets the kept one: the stream has moved to whole pictures.
    pub fn publish(&self, frame: Frame) {
        // Lock order is feeds, then streams (as in `register_feed`).
        let feeds = self.feeds.read().unwrap();
        let streams = self.streams.read().unwrap();
        if let Some((info, tx)) = streams.get(&frame.stream) {
            if info.kind != frame.kind {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return;
            }
            if matches!(frame.payload, Payload::Audio { channels: 0, .. }) {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return;
            }
            if matches!(&frame.payload, Payload::Ts { data, .. } if data.is_empty() || data.len() > 65536 || !data.len().is_multiple_of(188))
            {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return;
            }
            if matches!(&frame.payload, Payload::Packet { data, .. } if data.is_empty()) {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return;
            }
            if let Payload::Video {
                width,
                height,
                format,
                frame: body,
                part,
            } = &frame.payload
            {
                if format.check_body(*width, *height, body.len()).is_err()
                    || (*format == VideoFormat::Fmp4) != part.is_some()
                {
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                    return;
                }
                // An init is kept and sent under one write lock, which
                // `subscribe_with_init` takes to read: a subscriber either finds it kept or
                // receives it, never neither and never both. Only an init, or a whole
                // picture on a stream with one kept, takes the write lock; every other
                // video frame is sent without it, so streams do not wait on each other.
                match part {
                    Some(VideoPart::Init { .. }) => {
                        let mut inits = self.inits.write().unwrap();
                        inits.insert(frame.stream.clone(), frame.clone());
                        let _ = tx.send(frame);
                    }
                    None if self.inits.read().unwrap().contains_key(&frame.stream) => {
                        let mut inits = self.inits.write().unwrap();
                        inits.remove(&frame.stream);
                        let _ = tx.send(frame);
                    }
                    _ => {
                        let _ = tx.send(frame);
                    }
                }
                return;
            }
            if frame.kind == StreamKind::Event {
                if feeds.values().any(|f| *f == frame.stream) {
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                    return;
                }
                let source = &frame.provenance.source;
                if source.0 != "node"
                    && let Some(feed) = feeds.get(source)
                    && !self.unfed.read().unwrap().contains(&frame.stream)
                    && let Some((_, ftx)) = streams.get(feed)
                    && ftx.receiver_count() > 0
                {
                    let _ = ftx.send(Frame {
                        stream: feed.clone(),
                        ..frame.clone()
                    });
                }
            }
            let _ = tx.send(frame);
        }
    }

    /// Number of frames dropped for carrying the wrong kind for their stream, or an audio
    /// frame with 0 channels, or a video frame whose body does not fit its format.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Remove a stream; its sender is dropped, so subscribers see `Closed`
    /// once they have drained what was already sent.
    pub fn unregister(&self, id: &StreamId) {
        self.streams.write().unwrap().remove(id);
        self.unfed.write().unwrap().remove(id);
        self.feeds.write().unwrap().retain(|_, f| f != id);
        self.inits.write().unwrap().remove(id);
    }

    pub fn subscribe(&self, id: &StreamId) -> Option<broadcast::Receiver<Frame>> {
        self.streams
            .read()
            .unwrap()
            .get(id)
            .map(|(_, tx)| tx.subscribe())
    }

    /// The stream's newest `init` frame, if it has had one (and has not moved to whole
    /// pictures since), and a receiver of what is published after it; `None` if the stream
    /// is not registered. A compressed video stream's subscriber starts on the init without
    /// asking the job for one.
    pub fn subscribe_with_init(
        &self,
        id: &StreamId,
    ) -> Option<(Option<Frame>, broadcast::Receiver<Frame>)> {
        let streams = self.streams.read().unwrap();
        let (_, tx) = streams.get(id)?;
        let inits = self.inits.read().unwrap();
        Some((inits.get(id).cloned(), tx.subscribe()))
    }

    /// The stream's newest `init` frame, if it has one kept (see
    /// [`StreamBus::subscribe_with_init`]).
    pub fn kept_init(&self, id: &StreamId) -> Option<Frame> {
        self.inits.read().unwrap().get(id).cloned()
    }

    /// Live subscribers of a registered stream; `None` if it is not registered.
    pub fn receiver_count(&self, id: &StreamId) -> Option<usize> {
        self.streams
            .read()
            .unwrap()
            .get(id)
            .map(|(_, tx)| tx.receiver_count())
    }

    pub fn list(&self) -> Vec<StreamInfo> {
        self.streams
            .read()
            .unwrap()
            .values()
            .map(|(i, _)| i.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{SourceId, Span, Timestamp};

    #[test]
    fn a_role_is_listed_and_defaults_to_none() {
        let bus = StreamBus::new(4);
        let plain = bus.register(StreamKind::Audio, prov("s"));
        let marked = bus.register_with_role(StreamKind::Audio, prov("s"), Some("composite"));
        let list = bus.list();
        let role = |id: &StreamId| list.iter().find(|s| &s.id == id).unwrap().role.clone();
        assert_eq!(role(&plain), None);
        assert_eq!(role(&marked).as_deref(), Some("composite"));
        let json = serde_json::to_value(list.iter().find(|s| s.id == plain).unwrap()).unwrap();
        assert!(json["role"].is_null());
    }

    fn prov(src: &str) -> Provenance {
        Provenance {
            source: SourceId(src.into()),
            job: None,
            channel: None,
            span: Span {
                start_ns: Timestamp(0),
                end_ns: Timestamp(1),
            },
        }
    }

    fn job_prov(src: &str, job: &str) -> Provenance {
        Provenance {
            job: Some(crate::types::JobId(job.into())),
            ..prov(src)
        }
    }

    #[tokio::test]
    async fn feed_carries_every_event_of_a_source_with_its_job() {
        let bus = StreamBus::new(8);
        let feed = bus.register_feed(&SourceId("a".into()));
        let mut rx = bus.subscribe(&feed).unwrap();
        let s1 = bus.register(StreamKind::Event, job_prov("a", "j1"));
        let s2 = bus.register(StreamKind::Event, job_prov("a", "j2"));
        let mut own = bus.subscribe(&s1).unwrap();
        bus.publish(Frame::new(
            s1.clone(),
            job_prov("a", "j1"),
            Payload::Event(serde_json::json!({"n": 1})),
        ));
        bus.publish(Frame::new(
            s2.clone(),
            job_prov("a", "j2"),
            Payload::Event(serde_json::json!({"n": 2})),
        ));
        let f1 = rx.recv().await.unwrap();
        let f2 = rx.recv().await.unwrap();
        assert_eq!(
            (
                f1.stream.clone(),
                f1.provenance.job.clone().unwrap().0.as_str()
            ),
            (feed.clone(), "j1")
        );
        assert_eq!(
            (
                f2.stream.clone(),
                f2.provenance.job.clone().unwrap().0.as_str()
            ),
            (feed.clone(), "j2")
        );
        assert!(matches!(f1.payload, Payload::Event(ref v) if *v == serde_json::json!({"n": 1})));
        // The job's own stream still carries the frame, under its own id.
        assert_eq!(own.recv().await.unwrap().stream, s1);
    }

    #[tokio::test]
    async fn feed_skips_unfed_streams_other_sources_audio_and_node() {
        let bus = StreamBus::new(8);
        let feed = bus.register_feed(&SourceId("a".into()));
        let mut rx = bus.subscribe(&feed).unwrap();
        let unfed = bus.register_unfed(StreamKind::Event, job_prov("a", "fft"));
        let other = bus.register(StreamKind::Event, job_prov("b", "j"));
        let audio = bus.register(StreamKind::Audio, job_prov("a", "j"));
        let node = bus.register(StreamKind::Event, job_prov("node", "mix"));
        let fed = bus.register(StreamKind::Event, job_prov("a", "j"));
        let ev = |n| Payload::Event(serde_json::json!({"n": n}));
        bus.publish(Frame::new(
            unfed,
            job_prov("a", "fft"),
            Payload::Event(serde_json::json!({"q": [1]})),
        ));
        bus.publish(Frame::new(other, job_prov("b", "j"), ev(1)));
        bus.publish(Frame::new(
            audio,
            job_prov("a", "j"),
            Payload::Audio {
                sample_rate_hz: Hz(48_000),
                channels: 1,
                samples: Arc::from([0.0f32]),
            },
        ));
        bus.publish(Frame::new(node, job_prov("node", "mix"), ev(1)));
        bus.publish(Frame::new(fed, job_prov("a", "j"), ev(2)));
        let f = rx.recv().await.unwrap();
        assert!(matches!(f.payload, Payload::Event(ref v) if *v == serde_json::json!({"n": 2})));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn feed_is_registered_once_and_never_written_directly() {
        let bus = StreamBus::new(8);
        let feed = bus.register_feed(&SourceId("a".into()));
        assert_eq!(bus.register_feed(&SourceId("a".into())), feed);
        assert_eq!(bus.feed_of(&SourceId("a".into())), Some(feed.clone()));
        assert_eq!(bus.feed_of(&SourceId("b".into())), None);
        let mut rx = bus.subscribe(&feed).unwrap();
        bus.publish(Frame::new(
            feed.clone(),
            prov("a"),
            Payload::Event(serde_json::json!({"n": 1})),
        ));
        assert_eq!(bus.dropped(), 1);
        assert!(rx.try_recv().is_err());
        let info = bus.list().into_iter().find(|i| i.id == feed).unwrap();
        assert_eq!(
            (
                info.kind,
                info.provenance.job,
                info.provenance.source.0.as_str()
            ),
            (StreamKind::Event, None, "a")
        );
    }

    #[tokio::test]
    async fn subscriber_receives_published_frame() {
        let bus = StreamBus::new(8);
        let p = prov("s");
        let id = bus.register(StreamKind::Text, p.clone());
        let mut rx = bus.subscribe(&id).unwrap();
        bus.publish(Frame::new(id.clone(), p, Payload::Text("hi".into())));
        let f = rx.recv().await.unwrap();
        assert_eq!(f.stream, id);
        assert_eq!(f.kind, StreamKind::Text);
        assert!(matches!(f.payload, Payload::Text(ref s) if s == "hi"));
    }

    #[tokio::test]
    async fn publish_with_mismatched_kind_is_dropped_and_counted() {
        let bus = StreamBus::new(8);
        let p = prov("s");
        let id = bus.register(StreamKind::Text, p.clone());
        let mut rx = bus.subscribe(&id).unwrap();
        bus.publish(Frame::new(id, p, Payload::Event(serde_json::json!({}))));
        let got = tokio::time::timeout(std::time::Duration::from_millis(50), rx.recv()).await;
        assert!(got.is_err(), "mismatched frame must not be delivered");
        assert_eq!(bus.dropped(), 1);
    }

    #[tokio::test]
    async fn publish_refuses_audio_with_zero_channels() {
        let bus = StreamBus::new(8);
        let p = prov("s");
        let id = bus.register(StreamKind::Audio, p.clone());
        let mut rx = bus.subscribe(&id).unwrap();
        let audio = |channels| {
            Frame::new(
                id.clone(),
                p.clone(),
                Payload::Audio {
                    sample_rate_hz: Hz(8_000),
                    channels,
                    samples: Arc::from(vec![0.0f32; 4]),
                },
            )
        };
        bus.publish(audio(0));
        let got = tokio::time::timeout(std::time::Duration::from_millis(50), rx.recv()).await;
        assert!(got.is_err(), "a 0-channel frame must not be delivered");
        assert_eq!(bus.dropped(), 1);
        bus.publish(audio(2));
        assert!(rx.recv().await.is_ok());
    }

    #[tokio::test]
    async fn publish_refuses_a_video_body_that_does_not_fit_its_format() {
        let bus = StreamBus::new(8);
        let p = prov("s");
        let id = bus.register(StreamKind::Video, p.clone());
        let mut rx = bus.subscribe(&id).unwrap();
        let video = |format, len| {
            Frame::new(
                id.clone(),
                p.clone(),
                Payload::Video {
                    width: 4,
                    height: 2,
                    format,
                    frame: Arc::from(vec![0u8; len]),
                    part: None,
                },
            )
        };
        bus.publish(video(VideoFormat::Rgb8, 23));
        bus.publish(video(VideoFormat::Gray8, 24));
        bus.publish(video(VideoFormat::Png, 0));
        let got = tokio::time::timeout(std::time::Duration::from_millis(50), rx.recv()).await;
        assert!(
            got.is_err(),
            "a mismatched video frame must not be delivered"
        );
        assert_eq!(bus.dropped(), 3);
        bus.publish(video(VideoFormat::Rgb8, 24));
        bus.publish(video(VideoFormat::Gray8, 8));
        bus.publish(video(VideoFormat::Png, 10));
        for _ in 0..3 {
            assert!(rx.recv().await.is_ok());
        }
    }

    /// A 4 x 2 video frame on `id` of `format` with `part`, its body 8 bytes of `fill`.
    fn part_frame(id: &StreamId, format: VideoFormat, part: Option<VideoPart>, fill: u8) -> Frame {
        Frame::new(
            id.clone(),
            prov("s"),
            Payload::Video {
                width: 4,
                height: 2,
                format,
                frame: Arc::from(vec![fill; 8]),
                part,
            },
        )
    }

    fn init() -> VideoPart {
        VideoPart::Init {
            mime: "video/mp4; codecs=\"avc1.64001f\"".into(),
            generation: 0,
        }
    }

    #[test]
    fn a_generation_rides_on_an_init_and_a_key_and_old_pieces_still_read() {
        let init = VideoPart::Init {
            mime: "video/mp4".into(),
            generation: 3,
        };
        let key = VideoPart::Key { generation: 3 };
        assert_eq!(
            serde_json::to_value(&init).unwrap(),
            serde_json::json!({"part": "init", "mime": "video/mp4", "generation": 3})
        );
        assert_eq!(
            serde_json::to_value(&key).unwrap(),
            serde_json::json!({"part": "key", "generation": 3})
        );
        // A stream that numbers none reads and writes as before.
        assert_eq!(
            serde_json::to_value(VideoPart::KEY).unwrap(),
            serde_json::json!({"part": "key"})
        );
        let old: VideoPart = serde_json::from_value(serde_json::json!({"part": "key"})).unwrap();
        assert_eq!(old, VideoPart::KEY);
        let old: VideoPart =
            serde_json::from_value(serde_json::json!({"part": "init", "mime": "m"})).unwrap();
        assert_eq!(old.generation(), Some(0));
        assert_eq!(VideoPart::Delta.generation(), None);
        assert!(key.is_key() && init.is_init() && !key.is_init());
    }

    #[tokio::test]
    async fn the_bus_keeps_the_newest_generations_init() {
        let bus = StreamBus::new(8);
        let id = bus.register(StreamKind::Video, prov("s"));
        let init_of = |g| VideoPart::Init {
            mime: "video/mp4; codecs=\"avc1.64001f\"".into(),
            generation: g,
        };
        bus.publish(part_frame(&id, VideoFormat::Fmp4, Some(init_of(1)), 1));
        bus.publish(part_frame(
            &id,
            VideoFormat::Fmp4,
            Some(VideoPart::Key { generation: 1 }),
            2,
        ));
        bus.publish(part_frame(&id, VideoFormat::Fmp4, Some(init_of(2)), 3));
        let kept = bus.kept_init(&id).expect("kept");
        assert_eq!(body_of(&kept).1.and_then(|p| p.generation()), Some(2));
    }

    fn body_of(f: &Frame) -> (u8, Option<VideoPart>) {
        let Payload::Video { frame, part, .. } = &f.payload else {
            panic!("not video")
        };
        (frame[0], part.clone())
    }

    #[tokio::test]
    async fn the_bus_keeps_the_newest_init_for_a_late_subscriber() {
        let bus = StreamBus::new(8);
        let id = bus.register(StreamKind::Video, prov("s"));
        // Nothing kept before the stream has had an init.
        let (kept, _rx) = bus.subscribe_with_init(&id).unwrap();
        assert!(kept.is_none());
        bus.publish(part_frame(&id, VideoFormat::Fmp4, Some(init()), 1));
        bus.publish(part_frame(&id, VideoFormat::Fmp4, Some(VideoPart::KEY), 2));
        bus.publish(part_frame(&id, VideoFormat::Fmp4, Some(init()), 3));
        bus.publish(part_frame(
            &id,
            VideoFormat::Fmp4,
            Some(VideoPart::Delta),
            4,
        ));
        let (kept, mut rx) = bus.subscribe_with_init(&id).unwrap();
        assert_eq!(body_of(&kept.expect("the newest init")).0, 3);
        // Only what comes after is in the receiver: the init is not sent twice.
        assert!(rx.try_recv().is_err());
        bus.publish(part_frame(&id, VideoFormat::Fmp4, Some(VideoPart::KEY), 5));
        assert_eq!(body_of(&rx.recv().await.unwrap()).0, 5);
        // A stream that moves to whole pictures forgets its init: a late subscriber
        // starts on those.
        bus.publish(part_frame(&id, VideoFormat::Jpeg, None, 6));
        assert!(bus.subscribe_with_init(&id).unwrap().0.is_none());
        assert!(bus.subscribe_with_init(&StreamId::new()).is_none());
        assert_eq!(bus.dropped(), 0);
    }

    #[tokio::test]
    async fn an_fmp4_frame_without_a_part_is_refused() {
        let bus = StreamBus::new(8);
        let id = bus.register(StreamKind::Video, prov("s"));
        let mut rx = bus.subscribe(&id).unwrap();
        bus.publish(part_frame(&id, VideoFormat::Fmp4, None, 1));
        // And an empty fragment.
        bus.publish(Frame::new(
            id.clone(),
            prov("s"),
            Payload::Video {
                width: 4,
                height: 2,
                format: VideoFormat::Fmp4,
                frame: Arc::from(Vec::new()),
                part: Some(VideoPart::KEY),
            },
        ));
        assert_eq!(bus.dropped(), 2);
        assert!(rx.try_recv().is_err());
        bus.publish(part_frame(&id, VideoFormat::Fmp4, Some(VideoPart::KEY), 2));
        assert_eq!(
            body_of(&rx.recv().await.unwrap()),
            (2, Some(VideoPart::KEY))
        );
        assert_eq!(VideoFormat::Fmp4.name(), "fmp4");
    }

    #[tokio::test]
    async fn a_part_on_a_jpeg_frame_is_refused() {
        let bus = StreamBus::new(8);
        let id = bus.register(StreamKind::Video, prov("s"));
        let mut rx = bus.subscribe(&id).unwrap();
        bus.publish(part_frame(&id, VideoFormat::Jpeg, Some(VideoPart::KEY), 1));
        bus.publish(part_frame(&id, VideoFormat::Gray8, Some(init()), 2));
        assert_eq!(bus.dropped(), 2);
        assert!(rx.try_recv().is_err());
        // Nor is an init kept from a frame the bus refused.
        assert!(bus.subscribe_with_init(&id).unwrap().0.is_none());
    }

    /// A subscriber gets each init exactly once, kept or live, however publishing and
    /// subscribing interleave: the inits it is given are consecutive from the kept one.
    #[test]
    fn a_subscriber_racing_the_inits_gets_each_once() {
        const INITS: u8 = 200;
        for round in 0..20 {
            let bus = Arc::new(StreamBus::new(1024));
            let id = bus.register(StreamKind::Video, prov("s"));
            // Another stream's pictures meanwhile, which take no lock of the inits.
            let other = bus.register(StreamKind::Video, prov("s"));
            let publisher = {
                let (bus, id, other) = (bus.clone(), id.clone(), other.clone());
                std::thread::spawn(move || {
                    for n in 1..=INITS {
                        bus.publish(part_frame(&id, VideoFormat::Fmp4, Some(init()), n));
                        bus.publish(part_frame(&id, VideoFormat::Fmp4, Some(VideoPart::KEY), 0));
                        bus.publish(part_frame(&other, VideoFormat::Gray8, None, n));
                    }
                })
            };
            let subscribers: Vec<_> = (0..4)
                .map(|k| {
                    let (bus, id) = (bus.clone(), id.clone());
                    std::thread::spawn(move || {
                        // Each subscribes at its own moment in the run.
                        for _ in 0..(k * 50 + round * 7) {
                            std::thread::yield_now();
                        }
                        let (kept, rx) = bus.subscribe_with_init(&id).unwrap();
                        (kept.map(|f| body_of(&f).0), rx)
                    })
                })
                .collect();
            publisher.join().unwrap();
            for s in subscribers {
                let (kept, mut rx) = s.join().unwrap();
                let mut inits: Vec<u8> = kept.into_iter().collect();
                while let Ok(f) = rx.try_recv() {
                    if let (n, Some(VideoPart::Init { .. })) = body_of(&f) {
                        inits.push(n);
                    }
                }
                let first = *inits.first().unwrap_or(&(INITS + 1));
                let want: Vec<u8> = (first..=INITS).collect();
                assert_eq!(inits, want, "round {round}: inits given not each once");
            }
        }
    }

    #[test]
    fn whole_pictures_on_a_stream_without_an_init_leave_the_kept_ones_alone() {
        let bus = StreamBus::new(8);
        let a = bus.register(StreamKind::Video, prov("s"));
        let b = bus.register(StreamKind::Video, prov("s"));
        bus.publish(part_frame(&a, VideoFormat::Fmp4, Some(init()), 1));
        bus.publish(part_frame(&b, VideoFormat::Jpeg, None, 2));
        assert_eq!(body_of(&bus.kept_init(&a).unwrap()).0, 1);
        assert!(bus.kept_init(&b).is_none());
    }

    #[tokio::test]
    async fn unregister_forgets_the_init() {
        let bus = StreamBus::new(8);
        let id = bus.register(StreamKind::Video, prov("s"));
        bus.publish(part_frame(&id, VideoFormat::Fmp4, Some(init()), 1));
        assert!(bus.subscribe_with_init(&id).unwrap().0.is_some());
        bus.unregister(&id);
        assert!(bus.subscribe_with_init(&id).is_none());
        assert!(bus.inits.read().unwrap().is_empty());
    }

    #[test]
    fn link_types_round_trip_by_number_and_json() {
        for (lt, n, json) in [
            (LinkType::Ax25Kiss, 202, r#""ax25_kiss""#),
            (LinkType::User0, 147, r#""user0""#),
            (LinkType::RawIp, 101, r#""raw_ip""#),
            (LinkType::Ax25, 3, r#""ax25""#),
            (LinkType::ModeS, 148, r#""mode_s""#),
            (LinkType::Other(195), 195, r#"{"other":195}"#),
        ] {
            assert_eq!(lt.number(), n);
            assert_eq!(LinkType::from_number(n), lt);
            assert_eq!(serde_json::to_string(&lt).unwrap(), json);
            assert_eq!(serde_json::from_str::<LinkType>(json).unwrap(), lt);
        }
        // A named number never deserialises into `other`.
        assert!(serde_json::from_str::<LinkType>(r#"{"other":148}"#).is_err());
    }

    #[test]
    fn link_types_carry_their_registered_numbers() {
        assert_eq!(LinkType::Ax25Kiss.number(), 202);
        assert_eq!(LinkType::User0.number(), 147);
        assert_eq!(LinkType::RawIp.number(), 101);
        assert_eq!(
            serde_json::to_value(LinkType::Ax25Kiss).unwrap(),
            "ax25_kiss"
        );
    }

    #[tokio::test]
    async fn the_bus_refuses_an_empty_packet() {
        let bus = StreamBus::new(8);
        let p = prov("s");
        let id = bus.register(StreamKind::Packet, p.clone());
        let mut rx = bus.subscribe(&id).unwrap();
        let packet = |data: Vec<u8>| {
            Frame::new(
                id.clone(),
                p.clone(),
                Payload::Packet {
                    link_type: LinkType::User0,
                    data: Arc::from(data),
                },
            )
        };
        bus.publish(packet(vec![]));
        assert_eq!(bus.dropped(), 1);
        bus.publish(packet(vec![0, 1]));
        let got = rx.recv().await.unwrap();
        assert!(matches!(&got.payload, Payload::Packet { data, .. } if data.len() == 2));
        assert_eq!(bus.dropped(), 1);
    }

    #[tokio::test]
    async fn list_reports_registered_streams_with_provenance() {
        let bus = StreamBus::new(8);
        bus.register(StreamKind::Text, prov("a"));
        bus.register(StreamKind::Event, prov("b"));
        let mut l = bus.list();
        l.sort_by(|x, y| x.provenance.source.0.cmp(&y.provenance.source.0));
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].provenance.source, SourceId("a".into()));
        assert_eq!(l[1].kind, StreamKind::Event);
    }

    #[tokio::test]
    async fn unregister_closes_subscribers_and_drops_from_list() {
        let bus = StreamBus::new(8);
        let id = bus.register(StreamKind::Text, prov("s"));
        let mut rx = bus.subscribe(&id).unwrap();
        bus.unregister(&id);
        assert!(bus.list().is_empty());
        assert!(bus.subscribe(&id).is_none());
        assert!(matches!(
            rx.recv().await,
            Err(broadcast::error::RecvError::Closed)
        ));
    }

    #[test]
    fn receiver_count_tracks_subscribers() {
        let bus = StreamBus::new(1);
        let id = bus.register(StreamKind::Text, prov("s"));
        assert_eq!(bus.receiver_count(&id), Some(0));
        let _rx = bus.subscribe(&id).unwrap();
        assert_eq!(bus.receiver_count(&id), Some(1));
        assert_eq!(bus.receiver_count(&StreamId::new()), None);
    }

    #[test]
    fn subscribe_unknown_is_none() {
        assert!(StreamBus::new(1).subscribe(&StreamId::new()).is_none());
    }
}
