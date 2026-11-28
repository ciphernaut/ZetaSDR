//! Extract one programme from a live multiplex, following changes to its tables.
use crate::mpegts::{PACKET, Tables, crc32, pid};
use crate::stage::{Backend, Stage, StageContext, StageError, StageSpec};
use crate::stream::{Frame, Payload, StreamBus};
use crate::types::{StreamId, StreamKind};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Params {
    service: u16,
}

pub struct TsServiceStage(StageSpec);

impl Default for TsServiceStage {
    fn default() -> Self {
        Self(StageSpec {
            kind: "ts_service",
            inputs: vec![StreamKind::Ts],
            outputs: vec![StreamKind::Ts],
            params_schema: schemars::schema_for!(Params),
        })
    }
}

/// The mark of a null packet ([`flagged_mark`]) that stands, in the stage's output, for the
/// flagged packets of the programme it dropped from one input frame: a programme's picture
/// goes missing however fast the host is when its input is damaged, and the decoder after
/// this stage tells that from its own load by these. A program reading the output ignores a
/// null packet.
pub const FLAGGED_MARK: &[u8; 8] = b"ZETAFLAG";

/// A null packet (PID 0x1fff) marked [`FLAGGED_MARK`], then the count of flagged packets
/// dropped (32 bits, big-endian).
pub fn flagged_mark(count: u32) -> [u8; PACKET] {
    let mut packet = [0xff; PACKET];
    packet[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]);
    packet[4..12].copy_from_slice(FLAGGED_MARK);
    packet[12..16].copy_from_slice(&count.to_be_bytes());
    packet
}

/// The count a [`flagged_mark`] packet carries; `None` for any other packet.
pub fn flagged_in(packet: &[u8]) -> Option<u32> {
    (packet.len() >= 16 && packet[..3] == [0x47, 0x1f, 0xff] && &packet[4..12] == FLAGGED_MARK)
        .then(|| u32::from_be_bytes(packet[12..16].try_into().unwrap()))
}

/// How often at most the flagged count is noted: a note persists the job record under the
/// node's jobs lock, and a weak multiplex flags packets in most frames.
const NOTE_EVERY: Duration = Duration::from_secs(1);

/// Paces the `ts_service.flagged` note: once a [`NOTE_EVERY`] at most, and only when the
/// count changed since the last note.
#[derive(Default)]
struct NotePacer {
    noted: u64,
    at: Option<Instant>,
}

impl NotePacer {
    /// Whether `count` is to be noted at `now`; if so, it is taken as noted.
    fn due(&mut self, count: u64, now: Instant) -> bool {
        if count == self.noted
            || self
                .at
                .is_some_and(|at| now.duration_since(at) < NOTE_EVERY)
        {
            return false;
        }
        self.noted = count;
        self.at = Some(now);
        true
    }

    /// Whether `count` is still to be noted, whatever the time (the stream ended).
    fn last(&mut self, count: u64) -> bool {
        let due = count != self.noted;
        self.noted = count;
        due
    }
}

fn pat_packet(service: u16, pmt: u16, tsid: u16, version: u8, cc: u8) -> [u8; PACKET] {
    let mut packet = [0xff; PACKET];
    packet[..8].copy_from_slice(&[0x47, 0x40, 0, 0x10 | cc, 0, 0, 0xb0, 13]);
    packet[8..10].copy_from_slice(&tsid.to_be_bytes());
    packet[10..13].copy_from_slice(&[0xc1 | ((version & 31) << 1), 0, 0]);
    packet[13..15].copy_from_slice(&service.to_be_bytes());
    packet[15..17].copy_from_slice(&(0xe000 | pmt).to_be_bytes());
    let crc = crc32(&packet[5..17]);
    packet[17..21].copy_from_slice(&crc.to_be_bytes());
    packet
}

#[async_trait]
impl Stage for TsServiceStage {
    fn spec(&self) -> &StageSpec {
        &self.0
    }
    fn backend(&self) -> Backend {
        Backend::Cpu
    }
    async fn run(
        &self,
        params: serde_json::Value,
        mut inputs: Vec<broadcast::Receiver<Frame>>,
        outputs: Vec<StreamId>,
        bus: Arc<StreamBus>,
        cancel: CancellationToken,
        ctx: StageContext,
    ) -> Result<(), StageError> {
        let p: Params = serde_json::from_value(params)
            .map_err(|e| StageError::Failed(format!("ts_service: {e}")))?;
        let (Some(mut input), Some(out)) = (inputs.pop(), outputs.first()) else {
            return Err(StageError::Failed(
                "ts_service needs one input and output".into(),
            ));
        };
        let mut tables = Tables::default();
        let mut cc = 0;
        let mut gap = true;
        let mut flagged = 0u64;
        let mut pacer = NotePacer::default();
        let note = |flagged: u64| ctx.note(serde_json::json!({"ts_service": {"flagged": flagged}}));
        loop {
            let frame = tokio::select! {
                _ = cancel.cancelled() => return Err(StageError::Cancelled),
                f = input.recv() => match f {
                    Ok(f) => f,
                    Err(broadcast::error::RecvError::Closed) => {
                        if pacer.last(flagged) {
                            note(flagged);
                        }
                        return Ok(());
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => { gap = true; tables.gap(); continue; }
                }
            };
            let Payload::Ts {
                data,
                container,
                gap: source_gap,
            } = frame.payload
            else {
                continue;
            };
            if source_gap {
                tables.gap();
                gap = true;
            }
            let mut bytes = Vec::new();
            let mut dropped = 0u32;
            for packet in data.chunks_exact(PACKET) {
                let packet: &[u8; PACKET] = packet.try_into().unwrap();
                tables.feed(packet);
                let id = pid(packet);
                if id == 0 && packet[1] & 0x40 != 0 && packet[1] & 0x80 == 0 {
                    if let Some((tsid, version, pmt)) = tables.pat_entry(p.service) {
                        bytes.extend_from_slice(&pat_packet(p.service, pmt, tsid, version, cc));
                        cc = (cc + 1) % 16;
                    }
                } else if let Some(s) = tables.program(p.service)
                    && (id == s.pcr_pid
                        || id == s.pmt_pid
                        || s.pids.contains(&id)
                        || (id == 0x1fff && &packet[4..12] == b"ZETATSMK"))
                {
                    if packet[1] & 0x80 != 0 {
                        flagged += 1;
                        dropped += 1;
                        continue;
                    }
                    if s.scrambled || tables.scrambled(p.service) {
                        continue;
                    }
                    bytes.extend_from_slice(packet);
                }
            }
            if dropped > 0 {
                bytes.extend_from_slice(&flagged_mark(dropped));
            }
            if pacer.due(flagged, Instant::now()) {
                note(flagged);
            }
            if !bytes.is_empty() {
                bus.publish(Frame::new(
                    out.clone(),
                    frame.provenance,
                    Payload::Ts {
                        container,
                        gap,
                        data: Arc::from(bytes),
                    },
                ));
                gap = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A transport packet of `pid` with `payload` bytes after its header (the rest 0xff).
    fn packet(pid: u16, flagged: bool, payload: &[u8]) -> [u8; PACKET] {
        let mut p = [0xff; PACKET];
        p[..4].copy_from_slice(&[
            0x47,
            (pid >> 8) as u8 | if flagged { 0x80 } else { 0 },
            pid as u8,
            0x10,
        ]);
        p[4..4 + payload.len()].copy_from_slice(payload);
        p
    }

    /// The PAT (programme 1 on PMT PID 0x100) and the PMT (video on PID 0x101) of one
    /// programme.
    fn tables() -> Vec<u8> {
        let mut pat = vec![0, 0x00, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xe1, 0x00];
        let crc = crc32(&pat[1..]);
        pat.extend_from_slice(&crc.to_be_bytes());
        let mut pmt = vec![
            0, 0x02, 0xb0, 18, 0, 1, 0xc1, 0, 0, 0xe1, 0x01, 0xf0, 0, 0x1b, 0xe1, 0x01, 0xf0, 0,
        ];
        let crc = crc32(&pmt[1..]);
        pmt.extend_from_slice(&crc.to_be_bytes());
        let mut pat_packet = packet(0, false, &pat);
        pat_packet[1] |= 0x40;
        let mut pmt_packet = packet(0x100, false, &pmt);
        pmt_packet[1] |= 0x40;
        [pat_packet, pmt_packet].concat()
    }

    #[tokio::test]
    async fn the_flagged_packets_dropped_leave_a_mark_that_counts_them() {
        let bus = Arc::new(StreamBus::new(64));
        let prov = crate::types::Provenance {
            source: crate::types::SourceId("t".into()),
            job: None,
            channel: None,
            span: crate::types::Span {
                start_ns: crate::types::Timestamp(0),
                end_ns: crate::types::Timestamp(0),
            },
        };
        let input = bus.register(StreamKind::Ts, prov.clone());
        let output = bus.register(StreamKind::Ts, prov.clone());
        let mut out = bus.subscribe(&output).unwrap();
        let (rx, to, sender, cancel) = (
            bus.subscribe(&input).unwrap(),
            output.clone(),
            bus.clone(),
            CancellationToken::new(),
        );
        let stage = tokio::spawn(async move {
            TsServiceStage::default()
                .run(
                    serde_json::json!({"service": 1}),
                    vec![rx],
                    vec![to],
                    sender,
                    cancel,
                    StageContext::new(crate::types::SourceId("t".into())),
                )
                .await
        });
        let ts = |data: Vec<u8>| {
            Frame::new(
                input.clone(),
                prov.clone(),
                Payload::Ts {
                    container: crate::stream::TransportContainer::Mpegts,
                    gap: false,
                    data: Arc::from(data),
                },
            )
        };
        bus.publish(ts(tables()));
        // Two of the picture's packets flagged, one whole, and one flagged of another PID.
        let frame = [
            packet(0x101, true, b"a"),
            packet(0x101, false, b"b"),
            packet(0x101, true, b"c"),
            packet(0x200, true, b"d"),
        ]
        .concat();
        bus.publish(ts(frame));
        bus.unregister(&input);
        stage.await.unwrap().unwrap();
        let mut packets = Vec::new();
        while let Ok(f) = out.try_recv() {
            if let Payload::Ts { data, .. } = f.payload {
                packets.extend(data.chunks(PACKET).map(<[u8]>::to_vec));
            }
        }
        let marks: Vec<u32> = packets.iter().filter_map(|p| flagged_in(p)).collect();
        assert_eq!(
            marks,
            [2],
            "only the programme's flagged packets are counted"
        );
        assert!(
            packets.iter().any(|p| p[4] == b'b'),
            "the whole packet passes"
        );
        assert!(
            !packets
                .iter()
                .any(|p| pid(p.as_slice().try_into().unwrap()) == 0x101 && p[1] & 0x80 != 0)
        );
        assert_eq!(flagged_in(&packet(0x101, false, b"ZETAFLAG")), None);
    }

    #[test]
    fn the_flagged_count_is_noted_once_a_second_at_most_and_only_when_it_changed() {
        let mut pacer = NotePacer::default();
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        // Nothing flagged: nothing to note.
        assert!(!pacer.due(0, t0));
        assert!(pacer.due(3, at(20)));
        // Within the second, a new count waits.
        assert!(!pacer.due(9, at(40)));
        assert!(!pacer.due(50, at(1019)));
        // A second on, the latest count is noted.
        assert!(pacer.due(50, at(1020)));
        // Unchanged, it is not noted again, however long after.
        assert!(!pacer.due(50, at(5000)));
        assert!(pacer.due(51, at(5001)));
        // At the end, only a count not yet noted.
        assert!(!pacer.last(51));
        assert!(!pacer.due(52, at(5002)));
        assert!(pacer.last(52));
    }
}
