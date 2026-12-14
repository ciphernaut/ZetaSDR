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
//! bridge's feed and the run itself. The accept (the feed), the command reader and the
//! record writer all select on the session's single stop, and dropping the session —
//! whatever drops it, a returned run through [`Session::end`] or a run aborted mid-flight
//! through its own `Drop` — cancels that stop, so no task the session owns outlives it
//! and no port outlives the job.
//!
//! One disconnect signal, `gone`, covers the three ways a client goes: its command
//! socket closes (EOF), its read errors, or its IQ write fails (the writing side of its
//! socket is the feed's `WriterClosed`). The run selects on `gone` and ends as a program
//! exit does: the child is given its exit grace, then killed — a client that closed its
//! IQ before the child opened its output ends the run there, and not by the output
//! port's own error.
//!
//! The run's deadlines share one `start`, taken before the child is spawned: the IQ
//! deadline is `start + CLIENT_TIMEOUT`, and the output connect's own deadline is the
//! IQ deadline plus its window. The output connect selects `biased`, its first arm the
//! IQ outcome (its failure ends the run with its reason), the second `gone`, the third
//! the connect itself — and so an IQ failure always wins over the output error.
//!
//! One writer owns the job's record, [`persist`]: it reads the client's latest state
//! from a `watch` channel (its requests, the kinds whose differing requests were
//! ignored — each logged once — and a generation that grows with each command), waits
//! out the `PERSIST_EVERY` rate limit (whatever changes while it waits is in the one
//! write), writes the state off the runtime through `spawn_blocking` and awaits it.
//! On the stop it writes the latest state one last time and exits; the stage awaits it
//! before it returns, so no write lands after the run returns and none can overwrite a
//! newer state. The stream itself never changes on a request: the job's centre and rate
//! are the lease's, not the client's.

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

use super::Notes;
use crate::proc::{self, AbortOnDrop};

/// How long the program has to connect to its IQ port: after it the run fails with
/// `the program never connected to its IQ port`.
pub const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);
/// How often the client's requests are written to the job's record: one write each
/// window, whatever changes while it waits is in it (see [`persist`]).
pub const PERSIST_EVERY: Duration = Duration::from_millis(600);
/// How long the run, at its end, gives the session's tasks to finish: the command
/// reader stops at once, the record writer's last write is awaited inside it.
pub const END_BOUND: Duration = Duration::from_secs(3);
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

/// The client's state as the run keeps it: its last requests, the kinds whose
/// differing requests were ignored (each logged once), and a generation that grows
/// with each command, so the record writer knows which state it has written.
#[derive(Clone, Default)]
struct Record {
    generation: u64,
    requested_hz: Option<u64>,
    requested_center_hz: Option<u64>,
    ignored: Vec<&'static str>,
}

/// One run's rtl_tcp session: the single owner of everything the bridge holds for the
/// run — its stop, the client's disconnect, the client's state and the tasks that
/// read and persist it. The run holds it until it ends ([`Session::end`], which stops
/// and awaits the tasks, bounding the last record write inside the run's return), and
/// a run aborted mid-flight drops it, which stops the same tasks through `Drop`: no
/// task the session owns outlives it.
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
    /// The client's latest state, with the generation it reached.
    record: watch::Sender<Record>,
    /// The IQ accept's outcome, `None` until the accept fails: the failure's reason
    /// ends the run even while its output connect still waits.
    iq: watch::Sender<Option<String>>,
    /// The session's tasks: the record writer spawned at the session's start, the
    /// command reader at its client's. Stopped and awaited by [`Session::end`].
    tasks: Mutex<Vec<AbortOnDrop<()>>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // A run dropped mid-flight leaves the session without an owner: its tasks
        // select on the stop, so they end with the session and not after it.
        self.stop.cancel();
    }
}

impl Session {
    fn new(notes: Arc<Notes>, id: String, rates: Rates, start: Instant) -> Self {
        let (record, _) = watch::channel(Record::default());
        let (iq, _) = watch::channel(None);
        Self {
            notes,
            id,
            rates,
            start,
            stop: CancellationToken::new(),
            gone: CancellationToken::new(),
            record,
            iq,
            tasks: Mutex::new(Vec::new()),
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

    /// Tell the run the IQ accept failed, with the reason that ends it.
    fn set_iq(&self, m: String) {
        let _ = self.iq.send(Some(m));
    }

    /// Wait for the IQ accept's outcome: `changed` fires on its failure (a `None`
    /// outcome after one means the accept never failed).
    pub(crate) fn iq_watched(&self) -> watch::Receiver<Option<String>> {
        self.iq.subscribe()
    }

    /// The run's record writer, one for the session: it is awaited (bounded, by
    /// [`Session::end`]) before the run returns, so its last write lands inside the
    /// run and nothing writes after it.
    fn spawn_persist(self: &Arc<Self>) {
        let rx = self.record.subscribe();
        let (notes, rates, stop) = (self.notes.clone(), self.rates.clone(), self.stop.clone());
        let task = tokio::spawn(persist(rx, notes, rates, stop));
        proc::lock(&self.tasks).push(AbortOnDrop(task));
    }

    /// The client's command reader, spawned when the client is taken.
    fn spawn_reader(self: &Arc<Self>, r: tokio::net::tcp::OwnedReadHalf) {
        let (stop, gone) = (self.stop.clone(), self.gone.clone());
        let (rates, record, id) = (self.rates.clone(), self.record.clone(), self.id.clone());
        let task = tokio::spawn(read_commands(r, stop, gone, rates, record, id));
        proc::lock(&self.tasks).push(AbortOnDrop(task));
    }

    /// End the session with the run: its stop is cancelled and its tasks awaited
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
    /// starts so the port is there for it to find, and start the run's session: its
    /// record writer notes the bridge's rates in its job's context (the client's
    /// requests `null` until it sends a command).
    pub async fn start(
        notes: Arc<Notes>,
        id: &str,
        rates: Rates,
        start: Instant,
    ) -> io::Result<(Self, Arc<Session>)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let session = Arc::new(Session::new(notes, id.to_string(), rates, start));
        session.spawn_persist();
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
        Pin::new(&mut this.w).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().w).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().w).poll_shutdown(cx)
    }
}

impl Drop for Client {
    /// The writer's end is the client's for this run: the disconnect is cancelled
    /// whether the client went or the run did, so the run never waits on a dead one.
    fn drop(&mut self) {
        self.gone.cancel();
    }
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
/// read and dropped.
async fn read_commands(
    mut r: tokio::net::tcp::OwnedReadHalf,
    stop: CancellationToken,
    gone: CancellationToken,
    rates: Rates,
    record: watch::Sender<Record>,
    id: String,
) {
    let mut state = Record::default();
    let mut scratch = [0u8; 1024];
    let mut command = [0u8; COMMAND_LEN];
    let mut filled = 0usize;
    loop {
        let read = tokio::select! {
            biased;
            _ = stop.cancelled() => return,
            read = r.read(&mut scratch) => read,
        };
        let n = match read {
            Ok(0) | Err(_) => {
                // The client is gone: the run ends as a program exit does.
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
            state.generation += 1;
            let _ = record.send(state.clone());
        }
    }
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

/// The run's single writer of the client's state: it waits for a change, waits out
/// the [`PERSIST_EVERY`] rate limit (whatever changes while it waits is in the one
/// write), reads the latest record, writes it off the runtime through
/// `spawn_blocking` and awaits it, and on stop writes the latest one last time and
/// exits. The session owns this task and its end awaits it, so no write lands after
/// the run returns and none can overwrite a newer state: the ordering alone
/// guarantees it.
async fn persist(
    mut rx: watch::Receiver<Record>,
    notes: Arc<Notes>,
    rates: Rates,
    stop: CancellationToken,
) {
    // The generation of the record last written: `None` until the first write — the
    // record's initials, the bridge's rates and the client's `null` requests.
    let mut written: Option<u64> = None;
    loop {
        write_latest(&mut rx, &notes, &rates, &mut written).await;
        let stopped = tokio::select! {
            _ = rx.changed() => false,
            _ = stop.cancelled() => true,
        };
        if stopped {
            // One final write of the latest state, then exit — the run's return
            // awaits this task.
            write_latest(&mut rx, &notes, &rates, &mut written).await;
            return;
        }
        // The rate limit: whatever changes while it waits is in the next write.
        let until = Instant::now() + PERSIST_EVERY;
        tokio::select! {
            _ = stop.cancelled() => {
                write_latest(&mut rx, &notes, &rates, &mut written).await;
                return;
            }
            _ = tokio::time::sleep_until(until) => {}
        }
    }
}

/// Write `rx`'s latest record, when it moved since the last write: the write runs
/// off the runtime (it is synchronous, holding the record's job lock) and is
/// awaited, so nothing later follows it unseen.
async fn write_latest(
    rx: &mut watch::Receiver<Record>,
    notes: &Arc<Notes>,
    rates: &Rates,
    written: &mut Option<u64>,
) {
    let record = rx.borrow_and_update().clone();
    if written.is_none_or(|w| record.generation > w) {
        let (notes, rates) = (notes.clone(), rates.clone());
        let _ = tokio::task::spawn_blocking(move || {
            let ignored = record.ignored.clone();
            notes.merge(
                "rtl_tcp",
                json!({
                    "leased_hz": rates.leased_hz,
                    "delivered_hz": rates.delivered_hz,
                    "requested_hz": record.requested_hz,
                    "requested_center_hz": record.requested_center_hz,
                    "ignored": ignored,
                })
                .as_object()
                .expect("an object")
                .clone(),
            );
        })
        .await;
        *written = Some(record.generation);
    }
}

#[cfg(test)]
mod tests {
    use super::greeting;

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
}
