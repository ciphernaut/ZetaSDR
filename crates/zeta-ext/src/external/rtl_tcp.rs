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
//! A client that disconnects ends the run as a program exit does: the run waits on the
//! session's `gone` signal (`pump`), giving the child its exit grace, then killing it.
//! A run that stops while its client is still connected closes the port with it: the
//! accept and the command reader select on the run's stop, and the run awaits them
//! before it returns.
//!
//! The client's commands are read and dropped: rtl_tcp's protocol is one byte of command
//! and four of big-endian value. A set-frequency or set-rate command is recorded as the
//! client's last request; one that differs from what the bridge delivers is logged once
//! per kind and listed under `ignored`, the stream unchanged (the job's centre and rate
//! are the lease's, not the client's). The requests are kept in memory as they change
//! and written to the job's record at most once each [`PERSIST_EVERY`] window — off the
//! runtime, as every note is — so a client that alternates its requests does not rewrite
//! the record per command; the last state is written when the run ends.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::Notes;

/// How long the program has to connect to its IQ port: after it the run fails with
/// `the program never connected to its IQ port`.
pub const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the run, at its end, gives the command reader to note the client's last
/// requests before it is stopped.
pub const COMMAND_GRACE: Duration = Duration::from_millis(250);
/// How often the client's requests are written to the job's record: one write in
/// flight at a time, whatever changes while it waits in it (see [`State::persist_soon`]).
pub const PERSIST_EVERY: Duration = Duration::from_millis(500);
/// How long the run, at its end, waits for the last write of the client's requests:
/// the write is synchronous under the jobs lock, so it is bounded.
pub const END_NOTE_BOUND: Duration = Duration::from_secs(3);
/// The greeting's length: `RTL0`, a tuner type, a gain count — 12 bytes.
pub const GREETING_LEN: usize = 12;
/// The tuner the bridge names: an R820T, the common one.
const TUNER: u32 = 5;
/// The gain count the bridge names.
const GAINS: u32 = 29;
/// rtl_tcp's set-frequency command.
const SET_FREQUENCY: u8 = 0x01;
/// rtl_tcp's set-sample-rate command.
const SET_RATE: u8 = 0x02;
/// One command's length: a byte of kind, four of big-endian value.
const COMMAND_LEN: usize = 5;

/// The 12-byte greeting: `RTL0`, then a tuner type and a gain count, each a big-endian
/// word — the order `htonl` writes, and a client reading little-endian words would
/// name a tuner of 83886080.
pub fn greeting() -> [u8; GREETING_LEN] {
    let mut g = [0u8; GREETING_LEN];
    g[..4].copy_from_slice(b"RTL0");
    g[4..8].copy_from_slice(&TUNER.to_be_bytes());
    g[8..12].copy_from_slice(&GAINS.to_be_bytes());
    g
}

/// The bridge's rates: the band the lease gave the job, the rate the bridge writes (the
/// row's `input.rate_hz`) and the centre it delivers (the first IQ frame's centre).
#[derive(Clone)]
pub(crate) struct Rates {
    pub leased_hz: u64,
    pub delivered_hz: u64,
    pub center_hz: u64,
}

/// One run's rtl_tcp session: the states the client's commands move, the task that
/// reads them, and the signals the run and the session end each other with. The run
/// holds this from the bridge's start until its own end; [`State::end`] stops and
/// awaits the session's parts, so a run that returns leaves no command reader or
/// socket behind.
pub(crate) struct State {
    notes: Arc<Notes>,
    id: String,
    rates: Rates,
    /// The client's last set-rate command, `None` until sent.
    requested_hz: Mutex<Option<u64>>,
    /// The client's last set-frequency command, `None` until sent.
    requested_center_hz: Mutex<Option<u64>>,
    /// The kinds whose differing requests have been ignored, each logged once.
    ignored: Mutex<Vec<&'static str>>,
    /// Whether a request has changed since the job's record was last written.
    dirty: AtomicBool,
    /// Whether a write of the client's requests is already waiting out its
    /// [`PERSIST_EVERY`] window: one in flight at a time.
    persisting: AtomicBool,
    /// Set when the run ends: no note follows the last one.
    finished: AtomicBool,
    /// The feed's failure, when the bridge's IQ accept failed: the reason ends the run
    /// even while its output connect still waits, so a program that never connects for
    /// its IQ fails with that reason and not the port's. `None` until the feed fails.
    failed: Mutex<Option<String>>,
    /// Woken when `failed` is set: the permit is kept for a waiter that comes late.
    failed_notified: Notify,
    /// The run's command reader, joined by [`State::end`].
    reader: Mutex<Option<JoinHandle<()>>>,
    /// The run's stop: the accept and the command reader select on it, so a run that
    /// ends while its client is still connected closes them without waiting for the
    /// client's own end.
    stop: CancellationToken,
    /// Cancelled when the client disconnects: the run then ends as a program exit
    /// does (see [`super::pump`]).
    gone: CancellationToken,
}

impl State {
    fn new(notes: Arc<Notes>, id: String, rates: Rates) -> Self {
        Self {
            notes,
            id,
            rates,
            requested_hz: Mutex::new(None),
            requested_center_hz: Mutex::new(None),
            ignored: Mutex::new(Vec::new()),
            dirty: AtomicBool::new(false),
            persisting: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            failed: Mutex::new(None),
            failed_notified: Notify::new(),
            reader: Mutex::new(None),
            stop: CancellationToken::new(),
            gone: CancellationToken::new(),
        }
    }

    /// The disconnect signal the run's pump waits on.
    pub(crate) fn gone(&self) -> CancellationToken {
        self.gone.clone()
    }

    /// The client disconnected: the run ends as a program exit does.
    fn client_gone(&self) {
        self.gone.cancel();
    }

    /// Tell the run the bridge's IQ accept failed: the reason ends the run even while
    /// its output connect still waits, so a program that never connects for its IQ
    /// fails with that reason and not the port's.
    fn set_failed(&self, m: String) {
        *crate::proc::lock(&self.failed) = Some(m);
        self.failed_notified.notify_one();
    }

    /// The failure [`State::set_failed`] noted, when there was one.
    pub(crate) fn take_failed(&self) -> Option<String> {
        crate::proc::lock(&self.failed).take()
    }

    /// The feed's failure signal: woken by [`State::set_failed`], the permit kept for
    /// a waiter that comes after. The output connect races it.
    pub(crate) fn failed_at(&self) -> &Notify {
        &self.failed_notified
    }

    /// Note one whole command, recording the client's request and ignoring a differing
    /// one. Returns whether the client's state moved.
    fn apply(&self, record: &[u8; COMMAND_LEN]) -> bool {
        let value = u64::from(u32::from_be_bytes([
            record[1], record[2], record[3], record[4],
        ]));
        let mut moved = false;
        match record[0] {
            SET_FREQUENCY => {
                let mut hz = crate::proc::lock(&self.requested_center_hz);
                if *hz != Some(value) {
                    *hz = Some(value);
                    moved = true;
                }
                drop(hz);
                let mut ignored = crate::proc::lock(&self.ignored);
                if value != self.rates.center_hz && !ignored.contains(&"frequency") {
                    ignored.push("frequency");
                    moved = true;
                    eprintln!(
                        "[{}] rtl_tcp: ignoring set-frequency {value} Hz: the job serves {} Hz",
                        self.id, self.rates.center_hz
                    );
                }
            }
            SET_RATE => {
                let mut hz = crate::proc::lock(&self.requested_hz);
                if *hz != Some(value) {
                    *hz = Some(value);
                    moved = true;
                }
                drop(hz);
                let mut ignored = crate::proc::lock(&self.ignored);
                if value != self.rates.delivered_hz && !ignored.contains(&"rate") {
                    ignored.push("rate");
                    moved = true;
                    eprintln!(
                        "[{}] rtl_tcp: ignoring set-rate {value} Hz: the job serves {} Hz",
                        self.id, self.rates.delivered_hz
                    );
                }
            }
            // Every other command is read and dropped.
            _ => return moved,
        }
        moved
    }

    /// Write the client's state to the job's record (`external.rtl_tcp`), clearing
    /// `dirty`. Off the runtime only: the write is synchronous under the jobs lock.
    fn note(&self) {
        let requested_hz = *crate::proc::lock(&self.requested_hz);
        let requested_center_hz = *crate::proc::lock(&self.requested_center_hz);
        let ignored = crate::proc::lock(&self.ignored).clone();
        self.notes.merge(
            "rtl_tcp",
            json!({
                "leased_hz": self.rates.leased_hz,
                "delivered_hz": self.rates.delivered_hz,
                "requested_hz": requested_hz,
                "requested_center_hz": requested_center_hz,
                "ignored": ignored,
            })
            .as_object()
            .expect("an object")
            .clone(),
        );
        self.dirty.store(false, Ordering::SeqCst);
    }

    /// Write the client's requests to the job's record at most once each
    /// [`PERSIST_EVERY`] window, off the runtime: the write is synchronous under the
    /// jobs lock, so it never runs on a runtime thread. One write is in flight at a
    /// time; whatever changes while it waits is in it.
    fn persist_soon(self: &Arc<Self>) {
        if self.finished.load(Ordering::SeqCst) || self.persisting.swap(true, Ordering::SeqCst) {
            return;
        }
        let state = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(PERSIST_EVERY).await;
            if state.finished.load(Ordering::SeqCst) {
                state.persisting.store(false, Ordering::SeqCst);
                return;
            }
            // The note writes the job's record synchronously under its lock, so it
            // never runs on the runtime.
            let noted = state.clone();
            let _ = tokio::task::spawn_blocking(move || noted.note()).await;
            state.persisting.store(false, Ordering::SeqCst);
        });
    }

    /// End the session with the run: the command reader is given [`COMMAND_GRACE`] to
    /// note the client's last requests, then stopped (it selects on the run's stop),
    /// and the requests are written to the job's record one last time when any changed
    /// since the last write. Whatever the run held — its command reader, its socket —
    /// is closed by the time this returns.
    pub(crate) async fn end(self: &Arc<Self>) {
        // The run is over: no note follows the last one.
        self.finished.store(true, Ordering::SeqCst);
        let reader = crate::proc::lock(&self.reader).take();
        if let Some(mut reader) = reader
            && tokio::time::timeout(COMMAND_GRACE, &mut reader)
                .await
                .is_err()
        {
            self.stop.cancel();
            let _ = (&mut reader).await;
        }
        if self.dirty.swap(false, Ordering::SeqCst) {
            let state = self.clone();
            let _ = tokio::time::timeout(
                END_NOTE_BOUND,
                tokio::task::spawn_blocking(move || state.note()),
            )
            .await;
        }
    }
}

/// The bridge for one run: the listener bound before the program starts, and the
/// session state the run holds until it ends.
pub(crate) struct Bridge {
    listener: TcpListener,
    port: u16,
    state: Arc<State>,
}

impl Bridge {
    /// Bind a free loopback port — the run's `$iq_port` — and note the bridge's rates
    /// in the job's context (the client's requests `null` until it sends a command).
    /// Returns the bridge and the state the run holds until it ends (its command
    /// reader stopped and its requests written by [`State::end`]).
    pub async fn start(
        notes: Arc<Notes>,
        id: &str,
        rates: Rates,
    ) -> io::Result<(Self, Arc<State>)> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(State::new(notes, id.to_string(), rates));
        state.note();
        Ok((
            Self {
                listener,
                port,
                state: state.clone(),
            },
            state,
        ))
    }

    /// The port for `$iq_port`.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Take the first client to connect within [`CLIENT_TIMEOUT`] — or until the run
    /// stops, closing an accept in progress with it — greet it, and give the run the
    /// socket's writing end the feed writes the samples to. The client's commands are
    /// read by the task the run joins at its end.
    pub async fn accept(self) -> Result<tokio::net::tcp::OwnedWriteHalf, String> {
        let (stream, _) = tokio::select! {
            biased;
            _ = self.state.stop.cancelled() => {
                // A stop: no reason is set, so the run's own cancel (or stop) is what
                // its awaiters see, and not a failure.
                return Err("the run stopped before its IQ client connected".to_string());
            }
            r = tokio::time::timeout(CLIENT_TIMEOUT, self.listener.accept()) => match r {
                Ok(Ok(a)) => a,
                Ok(Err(e)) => {
                    self.state
                        .set_failed(format!("cannot take the program's IQ connection: {e}"));
                    return Err("cannot take the program's IQ connection".to_string());
                }
                Err(_) => {
                    self.state
                        .set_failed("the program never connected to its IQ port".to_string());
                    return Err("the program never connected to its IQ port".to_string());
                }
            },
        };
        // The listener closes with the first client — dropped before the greeting is
        // written, so a client that has been greeted knows the port is closed and a
        // second is refused.
        drop(self.listener);
        let _ = stream.set_nodelay(true);
        let (r, mut w) = stream.into_split();
        w.write_all(&greeting())
            .await
            .map_err(|e| format!("cannot greet the program's IQ client: {e}"))?;
        *crate::proc::lock(&self.state.reader) =
            Some(tokio::spawn(read_commands(r, self.state.clone())));
        Ok(w)
    }
}

/// Read the client's commands until it disconnects (or the run stops it at its end),
/// dropping each. A set-frequency or set-rate command is recorded as the client's
/// last request; one that differs from what the bridge delivers is logged once per
/// kind and listed under `ignored`, the stream unchanged. Every other command is
/// read and dropped.
async fn read_commands(r: tokio::net::tcp::OwnedReadHalf, state: Arc<State>) {
    let mut r = r;
    let mut scratch = [0u8; 1024];
    let mut record = [0u8; COMMAND_LEN];
    let mut filled = 0usize;
    loop {
        let read = tokio::select! {
            biased;
            _ = state.stop.cancelled() => return,
            read = r.read(&mut scratch) => read,
        };
        let n = match read {
            Ok(0) | Err(_) => {
                // The client is gone: the run ends as a program exit does.
                state.client_gone();
                return;
            }
            Ok(n) => n,
        };
        let mut moved = false;
        for b in &scratch[..n] {
            record[filled] = *b;
            filled += 1;
            if filled == COMMAND_LEN {
                filled = 0;
                moved |= state.apply(&record);
            }
        }
        if moved {
            state.dirty.store(true, Ordering::SeqCst);
            state.persist_soon();
        }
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
