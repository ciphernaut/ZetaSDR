//! The rtl_tcp bridge (spec mechanism 4, decision 11): a job's band served to a program
//! over a loopback TCP port the way rtl_tcp serves an RTL-SDR.
//!
//! The node binds a free loopback port before the program starts, so the program can do
//! no more than find it: `$iq_port` names the port in its arguments. The first client to
//! connect is the one served (decision 11: a TCP socket gives no portable way to prove
//! the peer is the child, and a loopback listener is what every program port of the node
//! already is); the listener closes with that first client — dropped before the greeting
//! is written, so a client that has been greeted knows the port is closed and a second
//! is refused — and with the job when no client has come.
//!
//! The bridge sends the 12-byte greeting (`RTL0`, a tuner type, a gain count), then the
//! band's IQ as `cu8` at the row's rate. The feed writes to the client's socket in place
//! of the program's stdin or fifo, so a client that stops reading presses the same
//! back-pressure that path already has and counts in the context whatever it counts. The
//! bridge adds no queue of its own.
//!
//! The client's commands are read and dropped: rtl_tcp's protocol is one byte of command
//! and four of big-endian value. A set-frequency or set-rate command is recorded as the
//! client's last request; one that differs from what the bridge delivers is logged once
//! per kind and listed under `ignored`, the stream unchanged (the job's centre and rate
//! are the lease's, not the client's). The reading outlives the feed — the input ends
//! before the client's last requests (`WriterClosed` does not itself end a run), so the
//! run gives it its final poll before it ends, and a request the client sent as the run
//! ended still lands in the context the run leaves behind.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::Notes;

/// How long the program has to connect to its IQ port.
pub const CLIENT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the run, at its end, gives the client's command reader to finish: the
/// reading outlives the feed, so the run joins it once its own work is done.
pub const COMMAND_GRACE: Duration = Duration::from_millis(250);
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

/// The 12-byte greeting: `RTL0`, then a tuner type and a gain count, each a
/// little-endian word.
pub fn greeting() -> [u8; GREETING_LEN] {
    let mut g = [0u8; GREETING_LEN];
    g[..4].copy_from_slice(b"RTL0");
    g[4..8].copy_from_slice(&TUNER.to_le_bytes());
    g[8..12].copy_from_slice(&GAINS.to_le_bytes());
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

/// The slot for the command reader the run joins, with [`COMMAND_GRACE`], once its own
/// work is done [`super`'s `pump`]: the reading outlives the feed.
pub(crate) type Commands = Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>;

/// The bridge for one run: the listener bound before the program starts, and the job
/// under which it notes its rates.
pub(crate) struct Bridge {
    listener: TcpListener,
    port: u16,
    notes: Arc<Notes>,
    id: String,
    rates: Rates,
    commands: Commands,
}

impl Bridge {
    /// Bind a free loopback port — the run's `$iq_port` — and note the bridge's rates
    /// in the job's context.
    pub async fn start(
        notes: Arc<Notes>,
        id: &str,
        rates: Rates,
        commands: Commands,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        // The client's requests are `null` until it sends a command.
        notes.merge(
            "rtl_tcp",
            json!({
                "leased_hz": rates.leased_hz,
                "delivered_hz": rates.delivered_hz,
                "requested_hz": null,
                "requested_center_hz": null,
                "ignored": [],
            })
            .as_object()
            .expect("an object")
            .clone(),
        );
        Ok(Self {
            listener,
            port,
            notes,
            id: id.to_string(),
            rates,
            commands,
        })
    }

    /// The port for `$iq_port`.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Take the first client to connect within [`CLIENT_TIMEOUT`], greet it, and give
    /// the run the socket's writing end the feed writes the samples to. The client's
    /// commands are read by a task the run joins at its end.
    pub async fn accept(self) -> Result<tokio::net::tcp::OwnedWriteHalf, String> {
        let (stream, _) = tokio::time::timeout(CLIENT_TIMEOUT, self.listener.accept())
            .await
            .map_err(|_| "the program never connected to its IQ port".to_string())?
            .map_err(|e| format!("cannot take the program's IQ connection: {e}"))?;
        // The listener closes with the first client — dropped before the greeting is
        // written, so a client that has been greeted knows the port is closed and a
        // second is refused.
        drop(self.listener);
        let _ = stream.set_nodelay(true);
        let (r, mut w) = stream.into_split();
        w.write_all(&greeting())
            .await
            .map_err(|e| format!("cannot greet the program's IQ client: {e}"))?;
        *crate::proc::lock(&self.commands) = Some(tokio::spawn(read_commands(
            r, self.notes, self.id, self.rates,
        )));
        Ok(w)
    }
}

/// Read the client's commands until it disconnects, dropping each. A set-frequency or
/// set-rate command is recorded as the client's last request; one that differs from
/// what the bridge delivers is logged once per kind and listed under `ignored`, the
/// stream unchanged. Every other command is read and dropped.
async fn read_commands(
    mut r: tokio::net::tcp::OwnedReadHalf,
    notes: Arc<Notes>,
    id: String,
    rates: Rates,
) {
    let mut requested_hz: Option<u64> = None;
    let mut requested_center_hz: Option<u64> = None;
    let mut ignored: Vec<&'static str> = Vec::new();
    let mut buf = [0u8; COMMAND_LEN];
    loop {
        if r.read_exact(&mut buf).await.is_err() {
            // The client is gone: the run ends by the program's exit.
            return;
        }
        let value = u64::from(u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]));
        let mut moved = false;
        match buf[0] {
            SET_FREQUENCY => {
                if requested_center_hz != Some(value) {
                    requested_center_hz = Some(value);
                    moved = true;
                }
                if value != rates.center_hz && !ignored.contains(&"frequency") {
                    ignored.push("frequency");
                    moved = true;
                    eprintln!(
                        "[{id}] rtl_tcp: ignoring set-frequency {value} Hz: the job serves {} Hz",
                        rates.center_hz
                    );
                }
            }
            SET_RATE => {
                if requested_hz != Some(value) {
                    requested_hz = Some(value);
                    moved = true;
                }
                if value != rates.delivered_hz && !ignored.contains(&"rate") {
                    ignored.push("rate");
                    moved = true;
                    eprintln!(
                        "[{id}] rtl_tcp: ignoring set-rate {value} Hz: the job serves {} Hz",
                        rates.delivered_hz
                    );
                }
            }
            // Every other command is read and dropped.
            _ => continue,
        }
        if moved {
            notes.merge(
                "rtl_tcp",
                json!({
                    "leased_hz": rates.leased_hz,
                    "delivered_hz": rates.delivered_hz,
                    "requested_hz": requested_hz,
                    "requested_center_hz": requested_center_hz,
                    "ignored": ignored,
                })
                .as_object()
                .expect("an object")
                .clone(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `RTL0`, an R820T tuner, 29 gains: little-endian words after the magic.
    #[test]
    fn the_greeting_is_rtl0_a_tuner_and_a_gain_count() {
        assert_eq!(
            greeting(),
            [
                b'R', b'T', b'L', b'0', // RTL0
                5, 0, 0, 0, // an R820T tuner
                29, 0, 0, 0 // 29 gains
            ]
        );
    }
}
