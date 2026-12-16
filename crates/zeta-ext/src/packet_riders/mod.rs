//! The `packet_rider` stage and the parsers a row that rides a job's packets names.
//!
//! A row with `rides: {stream: packet}` has a `packets` decoder: its `parser` names one
//! [`PacketRider`] here. The stage reads the parent job's packet stream and puts each
//! parser event into the row's envelope (`summary::envelope`), so the rider's events
//! carry the row's `protocol`, `summary`, `t_ns` and `access` as an in-process decoder's
//! do. The node expands the rider's graph, its `stream_in` reading the parent's packets
//! (`ops::packet_rider_graph`).

use std::sync::Arc;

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
        loop {
            let frame = tokio::select! {
                _ = cancel.cancelled() => return Err(StageError::Cancelled),
                f = rx.recv() => match f {
                    Ok(f) => f,
                    // A slow reader loses the packets the bus could not hold, as any
                    // stage reading another job's stream does.
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return Ok(()),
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
