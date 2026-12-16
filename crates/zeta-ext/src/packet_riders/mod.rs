//! The `packet_rider` stage and the parsers a row that rides a job's packets names.
//!
//! A row with `rides: {stream: packet}` has a `packets` decoder: its `parser` names one
//! [`PacketRider`] here. The stage reads the parent job's packet stream and puts each
//! parser event into the row's envelope (`summary::envelope`), so the rider's events
//! carry the row's `protocol`, `summary`, `t_ns` and `access` as an in-process decoder's
//! do. The node expands the rider's graph, its `stream_in` reading the parent's packets
//! (`ops::packet_rider_graph`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use zeta_core::modes::BUILTIN;
use zeta_core::modes::summary;
use zeta_core::stage::{Backend, Stage, StageContext, StageError, StageSpec};
use zeta_core::stream::{Frame, Payload, StreamBus};
use zeta_core::types::{StreamId, StreamKind, Timestamp};

#[cfg(feature = "test-fake")]
mod echo;
mod remote_id;
pub mod replay;

/// Under `test-fake`, a pause before a rider's first read, so a test can make the rider
/// fall behind its input on purpose. The checker runs in its own process, so the control
/// is the environment: `ZETA_TEST_RIDER_DELAY_ROW` names the rider's row,
/// `ZETA_TEST_RIDER_DELAY_MS` the pause, and `ZETA_TEST_RIDER_DELAY_RUNS` how many of
/// that row's runs take it (all of them when unset).
#[cfg(feature = "test-fake")]
mod test_delay {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    fn runs() -> &'static Mutex<HashMap<String, u32>> {
        static RUNS: OnceLock<Mutex<HashMap<String, u32>>> = OnceLock::new();
        RUNS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// The pause this run of `row` takes before its first read: `None` when the hook
    /// does not name the row, or its runs are used up.
    pub fn take(row: &str) -> Option<Duration> {
        let want = std::env::var("ZETA_TEST_RIDER_DELAY_ROW").ok()?;
        if want != row {
            return None;
        }
        let ms: u64 = std::env::var("ZETA_TEST_RIDER_DELAY_MS")
            .ok()?
            .parse()
            .ok()?;
        let limit: u32 = match std::env::var("ZETA_TEST_RIDER_DELAY_RUNS") {
            Ok(v) => v.parse().ok()?,
            Err(_) => u32::MAX,
        };
        let mut seen = runs().lock().unwrap();
        let count = seen.entry(want).or_default();
        if *count >= limit {
            return None;
        }
        *count += 1;
        Some(Duration::from_millis(ms))
    }
}

/// The stage kind, as a rider's graph names it (the node builds it, in `zeta-core`).
pub const PACKET_RIDER_KIND: &str = zeta_core::ops::PACKET_RIDER_KIND;

/// One packet of a job's packet stream, as a rider's parser reads it: a link-layer packet
/// and the time it was captured, answering the row's events' fields (before the
/// envelope).
pub trait PacketRider: Send {
    fn push(&mut self, link_type: u16, bytes: &[u8], t: Timestamp) -> Vec<Value>;
}

/// The parser `name`, `None` when this build has none of that name. A row naming one it
/// does not have fails its job with the list of those it does.
pub fn rider(name: &str) -> Option<Box<dyn PacketRider>> {
    match name {
        #[cfg(feature = "test-fake")]
        "echo" => Some(Box::new(echo::Echo)),
        remote_id::NAME => Some(Box::new(remote_id::RemoteId::default())),
        _ => None,
    }
}

/// The parsers this build has, sorted, for a refusal's list.
pub fn names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = Vec::new();
    if cfg!(feature = "test-fake") {
        names.push("echo");
    }
    names.push(remote_id::NAME);
    names
}

/// `packet_rider` parameters.
#[derive(JsonSchema, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct PacketRiderParams {
    /// The parser's name, one this build has (see [`rider`]).
    pub parser: String,
}

/// Reads its one packet input and publishes each parser event on its one event output,
/// in the job's mode row's envelope. The input closing ends it `Ok(())`; a cancel ends it
/// `Cancelled`. Without the job's row it fails at once (only a mode row's job rides
/// packets), and so does a parser this build has not got. A packet frame that is not a
/// packet (which the edge's kind forbids) is skipped.
///
/// A reader slower than its input loses the frames the bus could not hold: it goes on
/// with the next one, so its events carry a gap. The frames lost are noted in the job's
/// context as `packet_rider.lagged_frames` (the first lag at once, then at most once a
/// second, and once more as it ends), so a check can tell that a later event is not the
/// one a reader that kept up would have seen.
pub struct PacketRiderStage {
    spec: StageSpec,
}

impl PacketRiderStage {
    pub fn new() -> Self {
        Self {
            spec: StageSpec {
                kind: PACKET_RIDER_KIND,
                inputs: vec![StreamKind::Packet],
                outputs: vec![StreamKind::Event],
                params_schema: schemars::schema_for!(PacketRiderParams),
            },
        }
    }
}

impl Default for PacketRiderStage {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Stage for PacketRiderStage {
    fn spec(&self) -> &StageSpec {
        &self.spec
    }

    fn backend(&self) -> Backend {
        Backend::Cpu
    }

    async fn run(
        &self,
        params: serde_json::Value,
        inputs: Vec<broadcast::Receiver<Frame>>,
        outputs: Vec<StreamId>,
        bus: Arc<StreamBus>,
        cancel: CancellationToken,
        ctx: StageContext,
    ) -> Result<(), StageError> {
        let p: PacketRiderParams = serde_json::from_value(params)
            .map_err(|e| StageError::Failed(format!("packet_rider params: {e}")))?;
        let Some(row) = ctx.mode.clone() else {
            return Err(StageError::Failed(
                "packet_rider needs the job's mode row: a row that rides a job's packets runs it"
                    .into(),
            ));
        };
        let Some(mut rider) = rider(&p.parser) else {
            let have = names();
            return Err(StageError::Failed(format!(
                "unknown packet parser {:?}: this build has {}",
                p.parser,
                if have.is_empty() {
                    "none".to_string()
                } else {
                    have.join(", ")
                }
            )));
        };
        let Some(mut rx) = inputs.into_iter().next() else {
            return Err(StageError::Failed("packet_rider needs one input".into()));
        };
        let Some(out) = outputs.into_iter().next() else {
            return Err(StageError::Failed("packet_rider needs one output".into()));
        };
        #[cfg(feature = "test-fake")]
        if let Some(delay) = test_delay::take(&row.id.0) {
            tokio::time::sleep(delay).await;
        }
        // The frames lost to lags so far, the count last noted and when.
        let mut lagged: u64 = 0;
        let mut noted: u64 = 0;
        let mut last_note: Option<Instant> = None;
        let note = |ctx: &StageContext, lagged: u64| {
            ctx.note(serde_json::json!({"packet_rider": {"lagged_frames": lagged}}));
        };
        loop {
            let frame = tokio::select! {
                _ = cancel.cancelled() => {
                    if lagged > noted {
                        note(&ctx, lagged);
                    }
                    return Err(StageError::Cancelled);
                }
                f = rx.recv() => match f {
                    Ok(f) => f,
                    // A slow reader loses the packets the bus could not hold, as any
                    // stage reading another job's stream does. The count is noted at once
                    // for the first lag (so a check reading its event can see it), then at
                    // most once a second.
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        lagged += n;
                        let due = last_note
                            .is_none_or(|t: Instant| t.elapsed() >= Duration::from_secs(1));
                        if due {
                            note(&ctx, lagged);
                            noted = lagged;
                            last_note = Some(Instant::now());
                        }
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        if lagged > noted {
                            note(&ctx, lagged);
                        }
                        return Ok(());
                    }
                },
            };
            let Payload::Packet { link_type, data } = &frame.payload else {
                continue;
            };
            let t = frame.provenance.span.start_ns;
            for fields in rider.push(link_type.number(), data, t) {
                let ev = summary::envelope(&row, BUILTIN, t.0, fields);
                bus.publish(Frame::new(
                    out.clone(),
                    frame.provenance.clone(),
                    Payload::Event(ev),
                ));
            }
        }
    }
}
