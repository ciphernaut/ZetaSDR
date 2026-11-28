//! Stream routes: the `/stream/{id}` websocket push loop and `/streams/{id}/tail`.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade, close_code};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use tokio::sync::OwnedSemaphorePermit;
use tokio::sync::broadcast::{
    self,
    error::{RecvError, TryRecvError},
};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout};
use tokio_util::task::task_tracker::TaskTrackerToken;
use zeta_core::ops::{Op, OpError};
use zeta_core::stream::{Frame, Payload, StreamBus, VideoFormat, VideoPart};
use zeta_core::types::{StreamId, StreamKind};
use zeta_vrt::video::{SMOOTH, THUMB, VideoProfile, encode_frame, profile};
use zeta_vrt::{IqMeta, VrtEncoder, stream_id_of};

use crate::http::{Shared, StatsHandle, error_response, other};
use crate::wire::{CREDIT_CAP, CREDIT_MAX_GRANT, WsMessage, envelope, ws_frame};

fn unknown_stream(bus: &StreamBus, id: &StreamId) -> OpError {
    let mut known: Vec<String> = bus.list().into_iter().map(|i| i.id.0).collect();
    known.sort();
    OpError::Unknown {
        field: "stream".to_string(),
        value: id.0.clone(),
        known,
    }
}

#[derive(Deserialize)]
pub(crate) struct TailQuery {
    max_frames: u32,
    timeout_ms: u32,
}

/// `GET /streams/{id}/tail?max_frames=N&timeout_ms=T`: applies `Op::StreamTail`, so limits,
/// errors and the body (the `frames` result, as `POST /op` returns it) are the operation's.
/// An unknown stream is 404, any other operation error 422.
pub(crate) async fn tail_route(
    State(st): State<Shared>,
    Path(id): Path<String>,
    query: Result<Query<TailQuery>, QueryRejection>,
) -> Response {
    let Query(q) = match query {
        Ok(q) => q,
        Err(e) => return error_response(e.status(), other(e.body_text())),
    };
    let op = Op::StreamTail {
        stream: StreamId(id),
        max_frames: q.max_frames,
        timeout_ms: q.timeout_ms,
    };
    match st.node.apply(op).await {
        Ok(result) => Json(result).into_response(),
        Err(e @ OpError::Unknown { .. }) => error_response(StatusCode::NOT_FOUND, e),
        Err(e) => error_response(StatusCode::UNPROCESSABLE_ENTITY, e),
    }
}

#[derive(Deserialize)]
pub(crate) struct FormatQuery {
    format: Option<String>,
    /// `smooth`, `sharp` or `thumb`: the delivery profile of a video stream in binary mode.
    video: Option<String>,
}

/// How one connection delivers its stream.
enum Mode {
    Text,
    Binary,
    Video(&'static VideoProfile),
}

/// `GET /stream/{id}?format=text|binary[&video=smooth|sharp|thumb]`: 400, 404 and 503 are
/// answered before upgrading. `text` (or no `format`) pushes JSON text messages and ignores
/// `video`; `binary` pushes VRT packets for IQ and typed envelopes for the rest, paced by
/// the client's credits. A video stream in binary mode is sent under a profile (`smooth`
/// when `video` is absent): whole pictures as PNG (JPEG as it is outside `thumb`),
/// compressed video as it is, in order (see [`connection_video`]); `video` on any other
/// stream is 400.
pub(crate) async fn ws(
    State(st): State<Shared>,
    Path(id): Path<String>,
    query: Result<Query<FormatQuery>, QueryRejection>,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let (binary, asked) = match query {
        Ok(Query(q)) => match q.format.as_deref() {
            None | Some("text") => (false, None),
            Some("binary") => (true, q.video),
            Some(_) => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    other("format must be text or binary"),
                );
            }
        },
        Err(e) => return error_response(e.status(), other(e.body_text())),
    };
    let asked = match asked.as_deref().map(profile) {
        None => None,
        Some(Some(p)) => Some(p),
        Some(None) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                other("video must be smooth, sharp or thumb"),
            );
        }
    };
    let bus = st.node.bus();
    let id = StreamId(id);
    let Some((init, rx)) = bus.subscribe_with_init(&id) else {
        return error_response(StatusCode::NOT_FOUND, unknown_stream(&bus, &id));
    };
    let video = bus
        .list()
        .into_iter()
        .any(|i| i.id == id && i.kind == StreamKind::Video);
    let mode = match (binary, video, asked) {
        (false, _, _) => Mode::Text,
        (true, true, p) => Mode::Video(p.unwrap_or(&SMOOTH)),
        (true, false, None) => Mode::Binary,
        (true, false, Some(_)) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                other("video= applies to a video stream"),
            );
        }
    };
    let Ok(permit) = st.ws_slots.clone().try_acquire_owned() else {
        return error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            other("too many stream connections"),
        );
    };
    // Taken before upgrading so `Server::run` waits for an upgrade still in progress.
    let tracked = st.ws_tasks.token();
    let upgrade = match upgrade {
        Ok(u) => u,
        Err(e) => return error_response(e.status(), other(e.body_text())),
    };
    // A browser offers `zeta` beside its bearer subprotocol and closes the socket unless the
    // server picks one of the offered protocols.
    upgrade
        .protocols(["zeta"])
        .max_message_size(st.limits.ws_max_message_bytes)
        .on_upgrade(move |socket| async move {
            match mode {
                Mode::Text => connection(socket, init, rx, st, permit, tracked).await,
                Mode::Binary => connection_binary(socket, rx, st, id, permit, tracked).await,
                Mode::Video(p) => {
                    connection_video(socket, id, init, rx, st, p, permit, tracked).await;
                }
            }
        })
}

/// Counts a live connection for as long as it is held.
struct Live(StatsHandle);

impl Live {
    fn new(stats: &StatsHandle) -> Self {
        stats.ws_opened();
        Self(stats.clone())
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        self.0.ws_closed();
    }
}

/// Send `msg` within `limit`; `false` if it timed out or failed.
async fn send(socket: &mut WebSocket, msg: Message, limit: Duration) -> bool {
    matches!(timeout(limit, socket.send(msg)).await, Ok(Ok(())))
}

async fn send_json(socket: &mut WebSocket, msg: &WsMessage, limit: Duration) -> bool {
    let text = serde_json::to_string(msg).expect("WsMessage serialises");
    send(socket, Message::Text(text.into()), limit).await
}

/// Send `Closed { reason }`, then a close frame with `code`, both within one `limit`.
async fn close(socket: &mut WebSocket, reason: &str, code: u16, limit: Duration) {
    let closed = WsMessage::Closed {
        reason: reason.to_string(),
    };
    let text = serde_json::to_string(&closed).expect("WsMessage serialises");
    let frame = CloseFrame {
        code,
        reason: "".into(),
    };
    let _ = timeout(limit, async {
        socket.send(Message::Text(text.into())).await?;
        socket.send(Message::Close(Some(frame))).await
    })
    .await;
}

/// One task per connection; the permit, the live count and the tracker token are released on
/// every exit. A compressed video stream's kept `init` goes first.
async fn connection(
    mut socket: WebSocket,
    init: Option<Frame>,
    mut rx: broadcast::Receiver<Frame>,
    st: Shared,
    _permit: OwnedSemaphorePermit,
    _tracked: TaskTrackerToken,
) {
    let _live = Live::new(&st.stats);
    let limit = st.limits.ws_send_timeout;
    if let Some(init) = init
        && !send_json(&mut socket, &WsMessage::Frame(ws_frame(&init)), limit).await
    {
        st.stats.ws_dropped_slow();
        return;
    }
    loop {
        tokio::select! {
            biased;
            () = st.ws_shutdown.cancelled() => {
                close(&mut socket, "node shutting down", close_code::AWAY, limit).await;
                return;
            }
            inbound = socket.recv() => match inbound {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                Some(Ok(_)) => {}
            },
            next = rx.recv() => {
                let msg = match next {
                    Ok(frame) => WsMessage::Frame(ws_frame(&frame)),
                    Err(RecvError::Lagged(missed)) => WsMessage::Lagged { missed },
                    Err(RecvError::Closed) => {
                        close(&mut socket, "stream ended", close_code::NORMAL, limit).await;
                        return;
                    }
                };
                if !send_json(&mut socket, &msg, limit).await {
                    st.stats.ws_dropped_slow();
                    return;
                }
            }
        }
    }
}

/// `credit` after an inbound text message: a valid `{"type":"credit","packets":N}` with N in
/// `1..=CREDIT_MAX_GRANT` adds N, capped at `CREDIT_CAP`; anything else changes nothing.
fn granted(credit: u32, text: &str) -> u32 {
    match serde_json::from_str(text) {
        Ok(WsMessage::Credit { packets }) if (1..=CREDIT_MAX_GRANT).contains(&packets) => {
            credit.saturating_add(packets).min(CREDIT_CAP)
        }
        _ => credit,
    }
}

/// The binary messages for one frame: VRT packets for IQ (a context packet first when one is
/// due), one typed envelope for anything else.
fn binary_messages(encoder: &mut VrtEncoder, f: &Frame) -> Result<Vec<Vec<u8>>, String> {
    match &f.payload {
        Payload::Iq(b) => {
            let meta = IqMeta {
                center_hz: b.center_hz.0,
                sample_rate_hz: b.sample_rate_hz.0,
                bandwidth_hz: b.sample_rate_hz.0,
            };
            Ok(encoder.encode(b.t0.0, meta, &b.samples))
        }
        _ => envelope(f).map(|e| vec![e]),
    }
}

/// The binary-mode loop. Credit starts at 0 and every binary message spends one. A frame
/// that arrives with no credit is skipped and counted, as is one whose later packets found
/// the credit spent, one that cannot be enveloped, and any broadcast lag; the count goes out
/// as `{"type":"lagged","missed":K}` just before the next frame that is sent.
async fn connection_binary(
    mut socket: WebSocket,
    mut rx: broadcast::Receiver<Frame>,
    st: Shared,
    id: StreamId,
    _permit: OwnedSemaphorePermit,
    _tracked: TaskTrackerToken,
) {
    let _live = Live::new(&st.stats);
    let limit = st.limits.ws_send_timeout;
    let mut encoder = VrtEncoder::new(stream_id_of(&id.0));
    let mut credit: u32 = 0;
    let mut missed: u64 = 0;
    loop {
        tokio::select! {
            biased;
            () = st.ws_shutdown.cancelled() => {
                close(&mut socket, "node shutting down", close_code::AWAY, limit).await;
                return;
            }
            inbound = socket.recv() => match inbound {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                Some(Ok(Message::Text(t))) => credit = granted(credit, &t),
                Some(Ok(_)) => {}
            },
            next = rx.recv() => {
                let frame = match next {
                    Ok(frame) => frame,
                    Err(RecvError::Lagged(n)) => {
                        missed = missed.saturating_add(n);
                        continue;
                    }
                    Err(RecvError::Closed) => {
                        close(&mut socket, "stream ended", close_code::NORMAL, limit).await;
                        return;
                    }
                };
                if credit == 0 {
                    missed = missed.saturating_add(1);
                    st.stats.ws_credit_skipped();
                    continue;
                }
                let Ok(messages) = binary_messages(&mut encoder, &frame) else {
                    missed = missed.saturating_add(1);
                    continue;
                };
                if missed > 0 {
                    if !send_json(&mut socket, &WsMessage::Lagged { missed }, limit).await {
                        st.stats.ws_dropped_slow();
                        return;
                    }
                    missed = 0;
                }
                let total = messages.len();
                let mut sent = 0;
                for m in messages {
                    if credit == 0 {
                        break;
                    }
                    if !send(&mut socket, Message::Binary(m.into()), limit).await {
                        st.stats.ws_dropped_slow();
                        return;
                    }
                    credit -= 1;
                    sent += 1;
                }
                if sent < total {
                    missed = missed.saturating_add(1);
                    st.stats.ws_credit_skipped();
                }
            }
        }
    }
}

/// One video frame as the binary message `profile` sends: a PNG body (scaled to the
/// profile's width) in the typed envelope, keeping the frame's stream and provenance.
fn video_message(f: &Frame, profile: &VideoProfile) -> Result<Vec<u8>, String> {
    let Payload::Video {
        width,
        height,
        format,
        frame,
        ..
    } = &f.payload
    else {
        return Err("not a video frame".to_string());
    };
    if *format == VideoFormat::Jpeg && profile.name != "thumb" {
        return envelope(f);
    }
    let (png, width, height) = encode_frame(*width, *height, *format, frame, profile)?;
    envelope(&Frame::new(
        f.stream.clone(),
        f.provenance.clone(),
        Payload::Video {
            width,
            height,
            format: VideoFormat::Png,
            frame: Arc::from(png),
            part: None,
        },
    ))
}

/// How far behind live a compressed video socket may fall, by the span of what it holds,
/// before it is skipped forward to a key piece.
const BEHIND_NS: u64 = 2_000_000_000;
/// The most pieces a compressed video socket holds, whatever their spans say.
const MAX_PIECES: usize = 1024;
/// The most pieces sent between two looks at the client's messages and the bus.
const PIECES_PER_PASS: usize = 16;

/// Why a `thumb` socket on a compressed stream is closed.
pub(crate) const THUMB_ON_FMP4: &str =
    "this stream is compressed video; open the job's thumb stream";

/// The most inits of earlier generations a compressed video socket keeps: a key held from
/// before a change of program still finds its own.
const INITS_KEPT: usize = 4;

/// What a socket on a compressed video stream holds to send, in order: the pieces from a
/// key one on, each needing the ones before it, and before a key always the init of its own
/// generation ([`VideoPart`]): after a lag, the init the stream has now may belong to a
/// newer program than the key the socket goes on from.
#[derive(Default)]
struct Pieces {
    queue: VecDeque<Frame>,
    /// The newest init of each generation seen (at most [`INITS_KEPT`] besides the newest).
    inits: BTreeMap<u64, Frame>,
    /// The generation of the init in effect for what is queued last.
    effect: Option<u64>,
    /// Deltas are let go until a key piece comes.
    want_key: bool,
    /// The init goes again before that key piece.
    resend_init: bool,
    /// Whether a delta let go while waiting counts as missed: not before the socket's first
    /// key piece (a late join starts there), but after a skip.
    counting: bool,
    /// A piece has come: the stream is compressed video.
    seen: bool,
}

fn part_of(f: &Frame) -> Option<&VideoPart> {
    match &f.payload {
        Payload::Video { part, .. } => part.as_ref(),
        _ => None,
    }
}

/// The generation of an init or key frame.
fn generation_of(f: &Frame) -> u64 {
    part_of(f).and_then(VideoPart::generation).unwrap_or(0)
}

fn is_init(f: &Frame) -> bool {
    part_of(f).is_some_and(VideoPart::is_init)
}

fn is_key(f: &Frame) -> bool {
    part_of(f).is_some_and(VideoPart::is_key)
}

impl Pieces {
    /// A socket's pieces, starting with the stream's kept init when it has one.
    fn new(init: Option<Frame>) -> Self {
        let mut pieces = Self {
            want_key: true,
            ..Self::default()
        };
        if let Some(init) = init {
            pieces.effect = Some(generation_of(&init));
            pieces.keep(init.clone());
            pieces.queue.push_back(init);
        }
        pieces
    }

    /// Keeps `init` as its generation's.
    fn keep(&mut self, init: Frame) {
        self.inits.insert(generation_of(&init), init);
        while self.inits.len() > INITS_KEPT + 1 {
            self.inits.pop_first();
        }
    }

    /// Takes the bus's kept init (the stream's newest), as its generation's when that one is
    /// not known yet.
    fn learn(&mut self, kept: Option<Frame>) {
        if let Some(init) = kept
            && !self.inits.contains_key(&generation_of(&init))
        {
            self.keep(init);
        }
    }

    /// Whether any init is known.
    fn has_init(&self) -> bool {
        !self.inits.is_empty()
    }

    /// Takes `f`, a piece the bus published, and answers how many pieces were let go.
    fn push(&mut self, f: Frame) -> u64 {
        self.seen = true;
        match part_of(&f) {
            Some(VideoPart::Init { .. }) => {
                self.effect = Some(generation_of(&f));
                self.keep(f.clone());
                self.queue.push_back(f);
                self.want_key = true;
                self.resend_init = false;
                0
            }
            Some(VideoPart::Key { generation }) => {
                let generation = *generation;
                if std::mem::take(&mut self.resend_init) || self.effect != Some(generation) {
                    // A key whose own init is not known cannot be played: let it go, and
                    // wait for one that can.
                    let Some(init) = self.inits.get(&generation).cloned() else {
                        self.want_key = true;
                        return u64::from(self.counting);
                    };
                    self.queue.push_back(init);
                    self.effect = Some(generation);
                }
                self.want_key = false;
                self.counting = true;
                self.queue.push_back(f);
                self.trim()
            }
            _ if self.want_key => u64::from(self.counting),
            _ => {
                self.queue.push_back(f);
                self.trim()
            }
        }
    }

    /// The next piece to send.
    fn pop(&mut self) -> Option<Frame> {
        self.queue.pop_front()
    }

    /// When what is held spans more than [`BEHIND_NS`] (or [`MAX_PIECES`]), keeps it only
    /// from the newest key piece after the first, with its generation's init before it;
    /// with no such key, lets everything go and waits for the next. How many were let go.
    fn trim(&mut self) -> u64 {
        let start = |f: &Frame| f.provenance.span.start_ns.0;
        let first = self.queue.iter().find(|f| !is_init(f));
        let (Some(first), Some(last)) = (first, self.queue.back()) else {
            return 0;
        };
        if last.provenance.span.end_ns.0.saturating_sub(start(first)) <= BEHIND_NS
            && self.queue.len() <= MAX_PIECES
        {
            return 0;
        }
        let first_key = self.queue.iter().position(is_key);
        let newest_key = self.queue.iter().rposition(is_key);
        match (first_key, newest_key) {
            (Some(a), Some(k)) if k > a => {
                let generation = generation_of(&self.queue[k]);
                let gone = self.queue.drain(..k).filter(|f| !is_init(f)).count() as u64;
                // Every key queued had its own init, so this one's is known.
                if let Some(init) = self.inits.get(&generation) {
                    self.queue.push_front(init.clone());
                }
                gone
            }
            _ => self.let_go(0),
        }
    }

    /// Lets everything held go, after `lost` more the bus dropped: the socket goes on from
    /// the next key piece, its generation's init before it. How many were let go.
    fn let_go(&mut self, lost: u64) -> u64 {
        let held = self.queue.drain(..).filter(|f| !is_init(f)).count() as u64;
        self.want_key = true;
        self.resend_init = true;
        self.counting = true;
        held + lost
    }
}

/// Whether `f` is a piece of compressed video.
fn is_piece(f: &Frame) -> bool {
    matches!(
        &f.payload,
        Payload::Video {
            format: VideoFormat::Fmp4,
            ..
        }
    )
}

/// What a video socket holds between the bus and its client: the pieces of compressed
/// video, the newest whole picture, and what was let go since the last message sent.
struct Held<'a> {
    pieces: Pieces,
    latest: Option<Frame>,
    missed: u64,
    thumb: bool,
    /// The stream has ended: what is held is still sent, while credit lasts.
    ended: bool,
    bus: &'a StreamBus,
    id: &'a StreamId,
    stats: &'a StatsHandle,
}

/// Why a video socket closes: its reason and close code.
type Closing = (&'static str, u16);

impl Held<'_> {
    fn skipped(&mut self, n: u64) {
        self.missed = self.missed.saturating_add(n);
        self.stats.video_frames_skipped(n);
    }

    /// Takes what the bus gave the socket; `Some` when the socket must close at once. The
    /// stream's end only marks [`Held::ended`].
    fn take(&mut self, next: Result<Frame, RecvError>) -> Option<Closing> {
        match next {
            Ok(frame) if is_piece(&frame) => {
                if self.thumb {
                    return Some((THUMB_ON_FMP4, close_code::UNSUPPORTED));
                }
                // A whole picture still waiting is older than the stream's move to
                // compressed video.
                let mut gone = u64::from(self.latest.take().is_some());
                gone += self.pieces.push(frame);
                self.skipped(gone);
            }
            Ok(frame) => {
                if self.latest.replace(frame).is_some() {
                    self.skipped(1);
                }
            }
            Err(RecvError::Lagged(n)) => {
                // The frames lost may have held an init: the bus keeps the newest.
                self.pieces.learn(self.bus.kept_init(self.id));
                // A piece lost needs the ones after it gone too, up to a key piece.
                let gone = if self.pieces.seen || self.pieces.has_init() {
                    self.pieces.let_go(n)
                } else {
                    n
                };
                self.skipped(gone);
            }
            Err(RecvError::Closed) => self.ended = true,
        }
        None
    }

    /// Takes everything the bus has for the socket now, so that what waits is all in
    /// [`Pieces`], where the two-second rule sees it, and not in the receiver.
    fn drain(&mut self, rx: &mut broadcast::Receiver<Frame>) -> Option<Closing> {
        while !self.ended {
            let next = match rx.try_recv() {
                Ok(frame) => Ok(frame),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Lagged(n)) => Err(RecvError::Lagged(n)),
                Err(TryRecvError::Closed) => Err(RecvError::Closed),
            };
            if let Some(closing) = self.take(next) {
                return Some(closing);
            }
        }
        None
    }

    /// Whether the socket has nothing left to send: its stream ended, and what it held is
    /// sent or there is no credit to send it with.
    fn done(&self, credit: u32, encoding: bool) -> bool {
        self.ended
            && !encoding
            && (credit == 0 || (self.pieces.queue.is_empty() && self.latest.is_none()))
    }
}

/// The binary-mode loop for a video stream, credits as in [`connection_binary`].
///
/// Whole pictures (every format but `fmp4`): only the newest frame is kept. A frame that
/// waits, for credit or for the profile's `min_interval_ms` since the last send, is
/// replaced by the next one to arrive, which counts as missed and as
/// `video_frames_skipped`. A due frame is encoded off the runtime, one at a time and only
/// when it is sent, so a skipped frame costs nothing; one that cannot be encoded, and the
/// bus's lag, count as missed and as `video_frames_skipped` too, so the counter is the sum
/// of what the sockets report as missed.
///
/// Compressed video (`fmp4`, see [`Pieces`]): the stream's kept init first, then every
/// piece in order from the next key one, as it came, each spending a credit. Before each
/// piece is sent the bus's receiver is drained into the pieces held, so a client slow to
/// take them (a slow link, not only one short of credit) is held to the same rule: when
/// what waits spans more than two seconds, or the bus lags, the socket is skipped forward
/// to a key piece with the init sent again before it, and what was let go is counted. A
/// `thumb` socket is closed on such a stream, naming the job's thumb stream instead.
///
/// The count goes out as `{"type":"lagged","missed":K}` just before the next frame sent.
///
/// The socket looks at the node's shutdown before each piece, and at the client's messages
/// and the bus after [`PIECES_PER_PASS`] of them, so a client that takes pieces as fast as
/// they come is still closed at a shutdown, and its credit and Close are still read. When
/// the stream ends, what is held is still sent while credit lasts; then `stream ended`.
#[allow(clippy::too_many_arguments)]
async fn connection_video(
    mut socket: WebSocket,
    id: StreamId,
    init: Option<Frame>,
    mut rx: broadcast::Receiver<Frame>,
    st: Shared,
    profile: &'static VideoProfile,
    _permit: OwnedSemaphorePermit,
    _tracked: TaskTrackerToken,
) {
    let _live = Live::new(&st.stats);
    let limit = st.limits.ws_send_timeout;
    let thumb = profile.name == THUMB.name;
    if thumb && init.is_some() {
        close(&mut socket, THUMB_ON_FMP4, close_code::UNSUPPORTED, limit).await;
        return;
    }
    let bus = st.node.bus();
    let interval = Duration::from_millis(profile.min_interval_ms);
    let mut credit: u32 = 0;
    let mut held = Held {
        pieces: Pieces::new(init),
        latest: None,
        missed: 0,
        thumb,
        ended: false,
        bus: &bus,
        id: &id,
        stats: &st.stats,
    };
    let mut due_at = Instant::now();
    let mut encoding: Option<JoinHandle<Result<Vec<u8>, String>>> = None;
    loop {
        // Pieces go first, in order, and never wait for an encode or an interval.
        let mut sent = 0;
        while encoding.is_none() && credit > 0 && sent < PIECES_PER_PASS {
            if st.ws_shutdown.is_cancelled() {
                close(&mut socket, "node shutting down", close_code::AWAY, limit).await;
                return;
            }
            if let Some((reason, code)) = held.drain(&mut rx) {
                close(&mut socket, reason, code, limit).await;
                return;
            }
            let Some(piece) = held.pieces.pop() else {
                break;
            };
            let Ok(message) = envelope(&piece) else {
                // What follows it needs it: go on from the next key piece.
                let gone = held.pieces.let_go(1);
                held.skipped(gone);
                continue;
            };
            if held.missed > 0 {
                let lagged = WsMessage::Lagged {
                    missed: held.missed,
                };
                if !send_json(&mut socket, &lagged, limit).await {
                    st.stats.ws_dropped_slow();
                    return;
                }
                held.missed = 0;
            }
            if !send(&mut socket, Message::Binary(message.into()), limit).await {
                st.stats.ws_dropped_slow();
                return;
            }
            credit -= 1;
            sent += 1;
            st.stats.video_frame_sent();
        }
        if encoding.is_none()
            && credit > 0
            && held.pieces.queue.is_empty()
            && Instant::now() >= due_at
            && let Some(frame) = held.latest.take()
        {
            encoding = Some(tokio::task::spawn_blocking(move || {
                video_message(&frame, profile)
            }));
        }
        if held.done(credit, encoding.is_some()) {
            close(&mut socket, "stream ended", close_code::NORMAL, limit).await;
            return;
        }
        // A frame waits only for the interval: sleep until it is due.
        let waiting = encoding.is_none() && credit > 0 && held.latest.is_some();
        // Pieces still held after a full pass: back to sending them once the rest is seen.
        let more = encoding.is_none() && credit > 0 && !held.pieces.queue.is_empty();
        tokio::select! {
            biased;
            () = st.ws_shutdown.cancelled() => {
                close(&mut socket, "node shutting down", close_code::AWAY, limit).await;
                return;
            }
            inbound = socket.recv() => match inbound {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                Some(Ok(Message::Text(t))) => credit = granted(credit, &t),
                Some(Ok(_)) => {}
            },
            done = async { encoding.as_mut().expect("guarded").await }, if encoding.is_some() => {
                encoding = None;
                let Ok(Ok(message)) = done else {
                    held.skipped(1);
                    continue;
                };
                if held.missed > 0 {
                    let lagged = WsMessage::Lagged { missed: held.missed };
                    if !send_json(&mut socket, &lagged, limit).await {
                        st.stats.ws_dropped_slow();
                        return;
                    }
                    held.missed = 0;
                }
                if !send(&mut socket, Message::Binary(message.into()), limit).await {
                    st.stats.ws_dropped_slow();
                    return;
                }
                // Credit only grows while an encode runs, so the one it started with is here.
                credit -= 1;
                due_at = Instant::now() + interval;
                st.stats.video_frame_sent();
            }
            next = rx.recv(), if !held.ended => {
                if let Some((reason, code)) = held.take(next).or_else(|| held.drain(&mut rx)) {
                    close(&mut socket, reason, code, limit).await;
                    return;
                }
            }
            () = sleep_until(due_at), if waiting => {}
            () = std::future::ready(()), if more => {}
        }
    }
}
