//! The rtl_tcp bridge (spec mechanism 4, decision 11): a job's band served to a program
//! over a loopback TCP port the way rtl_tcp serves an RTL-SDR.
//!
//! The node binds a free loopback port before the program starts, so the program can
//! do no more than find it: `$iq_port` names the port in its arguments. The first client
//! to connect is the one served (decision 11: a TCP socket gives no portable way to prove
//! the peer is the child, and a loopback listener is what every program port of the node
//! already is); the listener closes with that first client — dropped before the greeting
//! is written, so a client that has been greeted knows the port is closed and a second
//! is refused — and with the job when no client has come.
//!
//! The bridge sends the 12-byte greeting (`RTL0`, a tuner type, a gain count), then the
//! band's IQ as `cu8` at the row's rate: an input at another rate is resampled to it.
//! The feed writes to the client's socket in place of the program's stdin or fifo, so a
//! client that stops reading presses the same back-pressure that path already has and
//! counts in the context whatever it counts. The bridge adds no queue of its own.
//!
//! One owner holds everything a run spawns: the [`Session`], an `Arc` shared by the
//! bridge's feed and the run itself. The accept (the feed) and the command reader select
//! on the session's single stop, and dropping the session — whatever drops it, a
//! returned run through [`Session::end`] or a run aborted mid-flight through its own
//! `Drop` — cancels that stop and aborts the tasks it owns (the feed's accept among
//! them), so no task the session owns outlives it and no port outlives the job.
//!
//! One disconnect signal, `gone`, covers only the ways the client the run serves goes:
//! its command socket closes (EOF), its read errors, or a write to it fails. The run
//! selects on `gone` and ends as a program exit does: the child is given its exit grace,
//! then killed — a client that closed its IQ before the child opened its output ends the
//! run there, and not by the output port's own error. The run's own end of the IQ stream
//! (its input closed, the feed dropping the client) is not the client going: a child that
//! reads its IQ to EOF and only then opens its output port still sends its last report.
//!
//! The run's deadlines share one `start`, taken before the child is spawned: the IQ
//! deadline is `start + CLIENT_TIMEOUT`, and the output connect's own deadline is the
//! IQ deadline plus its window. [`output_connect`] selects `biased`, its first arm the
//! IQ outcome (its failure ends the run with its reason, and one that failed before the
//! receiver subscribed is read from the watch's current value so it is not lost), the
//! second `gone` (which keeps polling the one connector it began for a short grace
//! before falling back to an empty reader, so a report the child wrote and exited on is
//! still read), the third the connect itself, and the fourth the deadline — and so an
//! IQ failure always wins over the output error.
//!
//! The command reader is the one writer of the job's record, the way every other stage
//! notes its own state: it calls [`Notes::merge`] inline, at most once per
//! [`NOTE_EVERY`](super::NOTE_EVERY), noting its latest requests, the kinds whose
//! differing requests were ignored (each logged once) and the bridge's rates, then once
//! more when it ends normally. Notes therefore come from one task, in order, and none
//! can overwrite a newer value. The stage awaits the reader on every normal path before
//! it returns, so no note lands after the run; a note in flight during a forced abort is
//! out of scope, as it is for every stage's notes. The stream itself never changes on a
//! request: the job's centre and rate are the lease's, not the client's.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWrite};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{CONNECT_TIMEOUT, NOTE_EVERY, Notes};
use crate::proc::{self, AbortOnDrop};

/// How long the program has to connect to its IQ port: after it the run fails with
/// `the program never connected to its IQ port`.
pub const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the run, at its end, gives the session's tasks to finish: the command
/// reader stops at once, its last note awaited inside it.
pub const END_BOUND: Duration = Duration::from_secs(3);
/// How long the output connect keeps polling the one connection it began after the
/// client's command socket closes: a child that reads its IQ to EOF, writes its last
/// report and exits closes that socket in the same breath, and the connection it
/// accepted is the one the report is on.
pub const LAST_CONNECT_GRACE: Duration = Duration::from_secs(1);
/// The greeting's length: `RTL0`, a tuner type, a gain count — 12 bytes.
pub const GREETING_LEN: usize = 12;

/// The bridge's rates: the band the lease gave the job, the rate the bridge writes (the
/// row's `input.rate_hz`) and the centre it delivers (the first IQ frame's centre).
#[derive(Clone)]
pub(crate) struct Rates {
    pub leased_hz: u64,
    pub delivered_hz: u64,
    pub center_hz: u64,
}

/// The client's state as the run keeps it: its last requests and the kinds whose
/// differing requests were ignored (each logged once).
#[derive(Clone, Default, PartialEq)]
struct Record {
    requested_hz: Option<u64>,
    requested_center_hz: Option<u64>,
    ignored: Vec<&'static str>,
}

/// The IQ accept's outcome: pending until it fails, then the reason that ends the run.
/// An initial `Pending` in the watch means a failure sent before the output connect
/// subscribed is still read from the watch's current value.
#[derive(Clone)]
enum Iq {
    Pending,
    Failed(String),
}

/// One run's rtl_tcp session: the single owner of everything the bridge holds for the
/// run — its stop, the client's disconnect, the client's state and the tasks that
/// read it. The run holds it until it ends ([`Session::end`], which stops and awaits
/// the reader, bounding its last note inside the run's return), and a run aborted
/// mid-flight drops it, which stops and aborts the same tasks through `Drop`: no task
/// the session owns outlives it.
pub(crate) struct Session {
    notes: Arc<Notes>,
    id: String,
    rates: Rates,
    /// The run's single start: its IQ deadline runs out `CLIENT_TIMEOUT` after it.
    start: Instant,
    stop: CancellationToken,
    /// The disconnect signal ([`gone`]): a client that goes ends the run as a program
    /// exit does, and its output connect stops waiting for the port the child never
    /// opens.
    gone: CancellationToken,
    /// The IQ accept's outcome, `Pending` until the accept fails: the failure's reason
    /// ends the run even while its output connect still waits.
    iq: watch::Sender<Iq>,
    /// The session's tasks: the command reader, spawned at its client's. Stopped and
    /// awaited by [`Session::end`].
    tasks: Mutex<Vec<AbortOnDrop<()>>>,
    /// The feed task's handle: its accept waits for the client. Aborted with the
    /// session on a run dropped mid-flight.
    feed: Mutex<Option<tokio::task::AbortHandle>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // A run dropped mid-flight leaves the session without an owner: cancel the
        // stop and abort the tasks it owns — the accept in the feed, the command
        // reader — so none ends after the session or holds its socket.
        self.stop.cancel();
        if let Some(h) = proc::lock(&self.feed).take() {
            h.abort();
        }
        for t in proc::lock(&self.tasks).drain(..) {
            t.0.abort();
        }
    }
}

impl Session {
    fn new(notes: Arc<Notes>, id: String, rates: Rates, start: Instant) -> Self {
        let (iq, _) = watch::channel(Iq::Pending);
        Self {
            notes,
            id,
            rates,
            start,
            stop: CancellationToken::new(),
            gone: CancellationToken::new(),
            iq,
            tasks: Mutex::new(Vec::new()),
            feed: Mutex::new(None),
        }
    }

    /// The IQ deadline, from the run's single `start`.
    pub(crate) fn iq_deadline(&self) -> Instant {
        self.start + CLIENT_TIMEOUT
    }

    /// The disconnect signal ([`gone`]): the run's pump and output connect wait on it.
    pub(crate) fn gone(&self) -> CancellationToken {
        self.gone.clone()
    }

    /// Note the client's `state` in the job's context with the bridge's three rates.
    fn note(&self, state: &Record) {
        self.notes.merge(
            "rtl_tcp",
            json!({
                "leased_hz": self.rates.leased_hz,
                "delivered_hz": self.rates.delivered_hz,
                "requested_hz": state.requested_hz,
                "requested_center_hz": state.requested_center_hz,
                "ignored": state.ignored,
            })
            .as_object()
            .expect("an object")
            .clone(),
        );
    }

    /// Tell the run the IQ accept failed, with the reason that ends it. `send_replace`
    /// keeps it even with no receiver yet: the output connect may subscribe later, and
    /// reads the watch's current value before it waits.
    fn set_iq(&self, m: String) {
        self.iq.send_replace(Iq::Failed(m));
    }

    /// The feed task's handle: its accept waits for the client, and the session aborts
    /// it if the run is dropped mid-flight.
    pub(crate) fn own_feed(&self, handle: tokio::task::AbortHandle) {
        *proc::lock(&self.feed) = Some(handle);
    }

    /// The client's command reader, spawned when the client is taken. It is the one
    /// writer of the client's record, noting inline at most once per [`NOTE_EVERY`].
    fn spawn_reader(self: &Arc<Self>, r: tokio::net::tcp::OwnedReadHalf) {
        let (stop, gone) = (self.stop.clone(), self.gone.clone());
        let (rates, notes, id) = (self.rates.clone(), self.notes.clone(), self.id.clone());
        let task = tokio::spawn(read_commands(r, stop, gone, rates, notes, id));
        proc::lock(&self.tasks).push(AbortOnDrop(task));
    }

    /// End the session with the run: its stop is cancelled and its reader awaited
    /// (bounded), so a run that returns holds neither a reader nor a socket, and the
    /// client's last state is in the job's record by the time it does.
    pub(crate) async fn end(&self) {
        self.stop.cancel();
        let tasks = std::mem::take(&mut *proc::lock(&self.tasks));
        for mut task in tasks {
            if !task.0.is_finished() {
                let _ = tokio::time::timeout(END_BOUND, &mut task.0).await;
            }
        }
    }
}

/// The bridge for one run: the listener bound before the program starts, and the
/// session the run holds until it ends.
pub(crate) struct Bridge {
    listener: TcpListener,
    port: u16,
    session: Arc<Session>,
}

impl Bridge {
    /// Bind a free loopback port — the run's `$iq_port` — ready before the program
    /// starts so the port is there for it to find, and start the run's session: the
    /// bridge's rates are noted in its job's context (the client's requests `null`
    /// until it sends a command), and its reader notes from there.
    pub async fn start(
        notes: Arc<Notes>,
        id: &str,
        rates: Rates,
        start: Instant,
    ) -> io::Result<(Self, Arc<Session>)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let session = Arc::new(Session::new(notes, id.to_string(), rates, start));
        // The bridge's rates are in the job's context before the program starts, its
        // requests `null` until the client sends a command: the reader notes from here.
        session.note(&Record::default());
        Ok((
            Self {
                listener,
                port,
                session: session.clone(),
            },
            session,
        ))
    }

    /// The port for `$iq_port`.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Take the first client to connect within the session's IQ deadline (or until
    /// the run stops, closing an accept in progress with it), and give the run the
    /// socket's writing end the feed writes the samples to. The client's commands
    /// are read by the task the run joins at its end.
    pub async fn accept(self) -> Result<Client, String> {
        let session = self.session;
        let (stream, _) = tokio::select! {
            biased;
            _ = session.stop.cancelled() => {
                return Err("the run stopped before its IQ client connected".to_string());
            }
            a = tokio::time::timeout_at(session.iq_deadline(), self.listener.accept()) => match a {
                Ok(Ok(a)) => a,
                Ok(Err(e)) => {
                    let m = format!("cannot take the program's IQ connection: {e}");
                    session.set_iq(m.clone());
                    return Err(m);
                }
                Err(_) => {
                    let m = "the program never connected to its IQ port".to_string();
                    session.set_iq(m.clone());
                    return Err(m);
                }
            },
        };
        // One client, the first: the listener closes with it, dropped before the
        // greeting is written, so a second client is refused.
        drop(self.listener);
        let _ = stream.set_nodelay(true);
        let (r, w) = stream.into_split();
        session.spawn_reader(r);
        Ok(Client::new(w, session.gone.clone()))
    }
}

/// The client's socket as the feed's writer: the greeting — `RTL0`, a tuner type and
/// a gain count, each a big-endian word the way `htonl` writes them — is the stream's
/// head, written before the first sample byte; a write that fails (the client has
/// gone) cancels the disconnect before the error surfaces, so the run ends by the
/// disconnect and not by a stalled write.
pub(crate) struct Client {
    w: tokio::net::tcp::OwnedWriteHalf,
    gone: CancellationToken,
    greeting: Vec<u8>,
    greeted: usize,
}

impl Client {
    fn new(w: tokio::net::tcp::OwnedWriteHalf, gone: CancellationToken) -> Self {
        Self {
            w,
            gone,
            greeting: greeting().to_vec(),
            greeted: 0,
        }
    }
}

impl AsyncWrite for Client {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        // The greeting is the stream's head: written before any sample byte, its own
        // partial writes included.
        while this.greeted < this.greeting.len() {
            let head = &this.greeting[this.greeted..];
            match Pin::new(&mut this.w).poll_write(cx, head) {
                Poll::Ready(Ok(n)) => this.greeted += n,
                Poll::Ready(Err(e)) => {
                    this.gone.cancel();
                    return Poll::Ready(Err(e));
                }
                Poll::Pending => return Poll::Pending,
            }
        }
        match Pin::new(&mut this.w).poll_write(cx, buf) {
            // The client has gone: the disconnect is cancelled before the write's
            // error surfaces, so the run ends by the disconnect and not by the feed's.
            Poll::Ready(Err(e)) => {
                this.gone.cancel();
                Poll::Ready(Err(e))
            }
            r => r,
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().w).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().w).poll_shutdown(cx)
    }
}

/// Nothing here: the run closing the IQ stream at the end of its input drops this
/// writer, and that is not the client going. Only the client's own EOF, read error or
/// failed write cancels `gone`.
impl Drop for Client {
    fn drop(&mut self) {}
}

/// The 12-byte greeting: `RTL0`, then a tuner type and a gain count, each a big-endian
/// word — the order `htonl` writes, and a client reading little-endian words would
/// name a tuner of 83886080.
pub fn greeting() -> [u8; GREETING_LEN] {
    let mut g = [0u8; GREETING_LEN];
    g[..4].copy_from_slice(b"RTL0");
    g[4..8].copy_from_slice(&5u32.to_be_bytes());
    g[8..12].copy_from_slice(&29u32.to_be_bytes());
    g
}

/// rtl_tcp's set-frequency command.
const SET_FREQUENCY: u8 = 0x01;
/// rtl_tcp's set-sample-rate command.
const SET_RATE: u8 = 0x02;
/// One command's length: a byte of kind, four of big-endian value.
const COMMAND_LEN: usize = 5;

/// Read the client's commands until it disconnects (or the run stops it at its end),
/// dropping each. A set-frequency or set-rate command is recorded as the client's
/// last request; one that differs from what the bridge delivers is logged once per
/// kind and listed under `ignored`, the stream unchanged. Every other command is
/// read and dropped. The client's state is noted inline at most once per
/// [`NOTE_EVERY`], and once more with the latest values when the reader ends, so
/// one task writes the record, in order, and no note can overwrite a newer value.
async fn read_commands(
    mut r: tokio::net::tcp::OwnedReadHalf,
    stop: CancellationToken,
    gone: CancellationToken,
    rates: Rates,
    notes: Arc<Notes>,
    id: String,
) {
    let mut state = Record::default();
    let mut last: Option<Record> = None;
    let mut at: Option<Instant> = None;
    let mut scratch = [0u8; 1024];
    let mut command = [0u8; COMMAND_LEN];
    let mut filled = 0usize;
    loop {
        let read = tokio::select! {
            biased;
            _ = stop.cancelled() => {
                // The run's stop: note the latest values once more before leaving.
                note(&notes, &rates, &state, &mut last, &mut at, true);
                return;
            }
            read = r.read(&mut scratch) => read,
        };
        let n = match read {
            Ok(0) | Err(_) => {
                // The client is gone: note the latest values, then end the run as a
                // program exit does.
                note(&notes, &rates, &state, &mut last, &mut at, true);
                gone.cancel();
                return;
            }
            Ok(n) => n,
        };
        let mut moved = false;
        for b in &scratch[..n] {
            command[filled] = *b;
            filled += 1;
            if filled == COMMAND_LEN {
                filled = 0;
                moved |= apply(&mut state, &command, &rates, &id);
            }
        }
        if moved {
            note(&notes, &rates, &state, &mut last, &mut at, false);
        }
    }
}

/// Note `state` in the job's context when it moved since the last note, at most once
/// per [`NOTE_EVERY`] unless `force` (the reader's normal end). Noted from the reader
/// alone, so the notes land in the order the client's state moved; a note in flight
/// when a run is aborted is out of scope, as every stage's notes are.
fn note(
    notes: &Notes,
    rates: &Rates,
    state: &Record,
    last: &mut Option<Record>,
    at: &mut Option<Instant>,
    force: bool,
) {
    if last.as_ref() == Some(state) {
        return;
    }
    if !force && at.is_some_and(|t| t.elapsed() < NOTE_EVERY) {
        return;
    }
    *at = Some(Instant::now());
    *last = Some(state.clone());
    notes.merge(
        "rtl_tcp",
        json!({
            "leased_hz": rates.leased_hz,
            "delivered_hz": rates.delivered_hz,
            "requested_hz": state.requested_hz,
            "requested_center_hz": state.requested_center_hz,
            "ignored": state.ignored,
        })
        .as_object()
        .expect("an object")
        .clone(),
    );
}

/// Note one whole command, recording the client's request and ignoring a differing
/// one. Returns whether the client's state moved.
fn apply(state: &mut Record, command: &[u8; COMMAND_LEN], rates: &Rates, id: &str) -> bool {
    let value = u64::from(u32::from_be_bytes([
        command[1], command[2], command[3], command[4],
    ]));
    let mut moved = false;
    match command[0] {
        SET_FREQUENCY => {
            if state.requested_center_hz != Some(value) {
                state.requested_center_hz = Some(value);
                moved = true;
            }
            if value != rates.center_hz && !state.ignored.contains(&"frequency") {
                state.ignored.push("frequency");
                moved = true;
                eprintln!(
                    "[{id}] rtl_tcp: ignoring set-frequency {value} Hz: the job serves {} Hz",
                    rates.center_hz
                );
            }
        }
        SET_RATE => {
            if state.requested_hz != Some(value) {
                state.requested_hz = Some(value);
                moved = true;
            }
            if value != rates.delivered_hz && !state.ignored.contains(&"rate") {
                state.ignored.push("rate");
                moved = true;
                eprintln!(
                    "[{id}] rtl_tcp: ignoring set-rate {value} Hz: the job serves {} Hz",
                    rates.delivered_hz
                );
            }
        }
        // Every other command is read and dropped.
        _ => return moved,
    }
    moved
}

/// Wait for the run's output port on the child, in the rtl_tcp rows' deadline order:
/// an IQ failure first (also one sent before this subscribed, read from the watch's
/// current value), then the client's disconnect, then the connect itself, then the
/// run's deadline — the IQ deadline plus the output's window.
pub(crate) enum OutputWait<T> {
    Connected(T),
    /// The client is gone and the child has not opened its output port.
    ClientGone,
    /// The IQ accept failed, with the reason that ends the run.
    IqFailed(String),
    /// The output's deadline passed without a connection.
    TimedOut,
}

pub(crate) async fn output_connect<T>(
    session: &Session,
    connect: impl Future<Output = T>,
) -> OutputWait<T> {
    let deadline = session.iq_deadline() + CONNECT_TIMEOUT;
    let mut iq = session.iq.subscribe();
    // The failure may have landed before this receiver subscribed, which `changed`
    // alone would not report: its current value is the first thing read.
    if let Iq::Failed(m) = iq.borrow().clone() {
        return OutputWait::IqFailed(m);
    }
    tokio::pin!(connect);
    tokio::select! {
        biased;
        _ = iq.changed() => match iq.borrow_and_update().clone() {
            Iq::Failed(m) => OutputWait::IqFailed(m),
            Iq::Pending => OutputWait::TimedOut,
        },
        _ = session.gone.cancelled() => {
            // The client's command socket closed; the child may have written its last
            // report and exited just now. Keep polling the one connector already in
            // flight for the grace — the report is on the connection it began — and
            // only then fall back to an empty reader.
            match tokio::time::timeout(LAST_CONNECT_GRACE, &mut connect).await {
                Ok(connected) => OutputWait::Connected(connected),
                Err(_) => OutputWait::ClientGone,
            }
        }
        connected = &mut connect => OutputWait::Connected(connected),
        _ = tokio::time::sleep_until(deadline) => OutputWait::TimedOut,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeta_core::stage::StageContext;
    use zeta_core::types::SourceId;

    /// `RTL0`, an R820T tuner, 29 gains: big-endian words after the magic, the order
    /// `htonl` writes (another order names a tuner of 83886080).
    #[test]
    fn the_greeting_is_rtl0_a_tuner_and_a_gain_count() {
        assert_eq!(
            greeting(),
            [
                b'R', b'T', b'L', b'0', // RTL0
                0, 0, 0, 5, // an R820T tuner
                0, 0, 0, 29 // 29 gains
            ]
        );
    }

    fn session(start: Instant) -> Session {
        let notes = Arc::new(Notes {
            ctx: StageContext::new(SourceId("s".into())),
            external: Mutex::new(serde_json::Map::new()),
        });
        Session::new(
            notes,
            "test".into(),
            Rates {
                leased_hz: 0,
                delivered_hz: 48_000,
                center_hz: 0,
            },
            start,
        )
    }

    /// The output connect's arms are ordered: the IQ outcome, then `gone`, then the
    /// connect, then the deadline. An IQ failure published before the connect
    /// subscribed is still read from the watch, so when the stage is first polled
    /// after both deadlines have passed the failure wins over the deadline.
    #[tokio::test]
    async fn an_iq_failure_wins_after_both_deadlines_have_passed() {
        let start = Instant::now() - CLIENT_TIMEOUT - CONNECT_TIMEOUT - Duration::from_secs(1);
        let session = session(start);
        session.set_iq("the IQ accept failed".into());
        match output_connect(&session, std::future::pending::<()>()).await {
            OutputWait::IqFailed(m) => assert_eq!(m, "the IQ accept failed"),
            _ => panic!("the IQ failure wins over the deadline"),
        }
    }

    /// The output connect's grace keeps polling the one connector it began: a
    /// connection that becomes ready 700 ms after `gone` — across the 500 ms boundary
    /// the old code gave the first connector — is still taken from that connector,
    /// with its report. Time is paused, so the boundary is exact rather than a socket
    /// scheduling race. (The old code, after 500 ms, started a second connector that
    /// stayed pending and never polled the first again, so it returned `ClientGone`
    /// while this connector's report waited unnoticed.)
    #[tokio::test(start_paused = true)]
    async fn the_grace_keeps_polling_the_connector_it_began() {
        let session = session(Instant::now());
        let (tx, rx) = tokio::sync::oneshot::channel::<&'static str>();
        let connect = async move { rx.await.expect("the report's connection") };
        let output = output_connect(&session, connect);
        let driver = async {
            // The first connector is polled once before the client goes.
            tokio::task::yield_now().await;
            session.gone.cancel();
            // The report's connection is the one already in flight, ready 700 ms
            // after `gone`; a replacement connector would be another, untouched
            // future and would receive nothing.
            tokio::time::sleep(Duration::from_millis(700)).await;
            tx.send("the report")
                .expect("the first connector is still polled");
        };
        let (outcome, ()) = tokio::join!(output, driver);
        match outcome {
            OutputWait::Connected(report) => assert_eq!(report, "the report"),
            _ => panic!("the first connector's report is used"),
        }
    }

    /// With no IQ failure, a connect still pending after both deadlines ends the wait
    /// by the deadline, not before it.
    #[tokio::test]
    async fn a_pending_connect_ends_at_the_output_deadline() {
        let start = Instant::now() - CLIENT_TIMEOUT - CONNECT_TIMEOUT - Duration::from_secs(1);
        let session = session(start);
        match output_connect(&session, std::future::pending::<()>()).await {
            OutputWait::TimedOut => {}
            _ => panic!("the deadline ends the wait"),
        }
    }
}
