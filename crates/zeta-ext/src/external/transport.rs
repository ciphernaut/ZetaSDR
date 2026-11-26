//! Aligned MPEG-TS packet batches from a handler's local TCP output.
use super::*;
use std::collections::HashMap;
use zeta_core::stream::TransportContainer;

const PACKET: usize = 188;
const MAX_BYTES: usize = 65536;

pub(super) struct TransportReader {
    pub out: Option<StreamId>,
    pub events: StreamId,
    pub bus: Arc<StreamBus>,
    pub notes: Arc<Notes>,
    pub source: SourceId,
    pub last_prov: Arc<Mutex<Option<Provenance>>>,
    pub origin: Arc<std::sync::OnceLock<Timestamp>>,
    pub rate: u64,
    pub input_done: Arc<AtomicBool>,
}

#[derive(Default)]
struct Quality {
    packets: u64,
    flagged: u64,
    dropped: u64,
    continuity: u64,
    resyncs: u64,
    gaps: u64,
}

#[derive(Default)]
struct State {
    tables: zeta_core::mpegts::Tables,
    services: Option<Value>,
    quality: Quality,
    previous: HashMap<u16, [u8; PACKET]>,
    aligned: bool,
    batch: Vec<u8>,
    gap: bool,
    time: Option<Timestamp>,
}

impl State {
    fn discontinuity(&mut self) {
        self.tables.gap();
        self.quality.gaps += 1;
        self.previous.clear();
        self.gap = true;
    }

    fn observe(&mut self, packet: &[u8; PACKET]) {
        self.quality.packets += 1;
        let pid = u16::from_be_bytes([packet[1] & 31, packet[2]]);
        if packet[1] & 0x80 != 0 {
            self.quality.flagged += 1;
            self.previous.remove(&pid);
            return;
        }
        if pid == 0x1fff {
            return;
        }
        let control = packet[3];
        if control & 0x20 != 0 && packet[4] > 0 && packet[5] & 0x80 != 0 {
            self.previous.remove(&pid);
        }
        if control & 0x10 == 0 {
            return;
        }
        if let Some(last) = self.previous.insert(pid, *packet)
            && last != *packet
            && control & 15 != last[3].wrapping_add(1) & 15
        {
            self.quality.continuity += 1;
        }
    }
}

impl TransportReader {
    pub async fn run(self, port: u16) {
        let Ok(mut socket) = connect_until(port, std::future::pending()).await else {
            self.notes
                .set("transport", "handler did not open its transport port");
            return;
        };
        let decoder = crate::av_probe::installed().await;
        let mut state = State {
            aligned: true,
            ..State::default()
        };
        let mut pending = Vec::new();
        let mut buf = [0; 16384];
        let mut flush = tokio::time::interval(Duration::from_millis(20));
        let mut report = tokio::time::interval(Duration::from_secs(1));
        flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        report.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        report.tick().await;
        let mut since = Instant::now();
        let reason = loop {
            tokio::select! {
                result = socket.read(&mut buf) => match result {
                    Ok(0) => break "handler closed its transport output".to_owned(),
                    Err(e) => break format!("transport read: {e}"),
                    Ok(n) => {
                        pending.extend_from_slice(&buf[..n]);
                        self.consume(&mut pending, &mut state, &decoder);
                    }
                },
                _ = flush.tick() => self.flush(&mut state),
                _ = report.tick() => {
                    let q = std::mem::take(&mut state.quality);
                    let seconds = since.elapsed().as_secs_f64();
                    since = Instant::now();
                    let per_second = |n: u64| (n as f64 / seconds).round() as u64;
                    let event = serde_json::json!({
                        "protocol": "ts", "type": "quality", "packets_s": per_second(q.packets),
                        "bitrate_bps": per_second(q.packets * 188 * 8), "flagged_s": per_second(q.flagged),
                        "dropped_s": per_second(q.dropped), "continuity_s": per_second(q.continuity),
                        "resyncs": q.resyncs, "gaps": q.gaps, "readers": self.readers(),
                    });
                    self.bus.publish(Frame::new(self.events.clone(), provenance(&self.last_prov, &self.source), Payload::Event(event)));
                }
            }
        };
        self.flush(&mut state);
        if !self.input_done.load(Ordering::SeqCst) {
            self.notes.set("transport", reason);
        }
    }

    fn readers(&self) -> usize {
        self.out
            .as_ref()
            .and_then(|id| self.bus.receiver_count(id))
            .unwrap_or(0)
    }

    fn consume(&self, pending: &mut Vec<u8>, state: &mut State, decoder: &crate::av_probe::Decoder) {
        let mut data = &pending[..];
        while data.len() >= PACKET {
            if data[0] != 0x47 && state.aligned {
                self.flush(state);
                state.discontinuity();
                state.aligned = false;
            }
            if !state.aligned {
                let Some(offset) = data.iter().position(|&b| b == 0x47) else {
                    data = &[];
                    break;
                };
                data = &data[offset..];
                if data.len() <= PACKET {
                    break;
                }
                if data[PACKET] != 0x47 {
                    data = &data[1..];
                    continue;
                }
                state.aligned = true;
                state.quality.resyncs += 1;
            }
            let packet: &[u8; PACKET] = data[..PACKET].try_into().unwrap();
            data = &data[PACKET..];
            if packet[..3] == [0x47, 0x1f, 0xff]
                && packet[3] & 0xf0 == 0x10
                && &packet[4..12] == b"ZETATSMK"
                && packet[12] == 1
                && matches!(packet[13], 1 | 2)
            {
                self.flush(state);
                let value = u64::from_be_bytes(packet[14..22].try_into().unwrap());
                match packet[13] {
                    1 => {
                        state.time = self.origin.get().map(|origin| {
                            Timestamp(
                                origin.0.saturating_add(
                                    (value as u128 * 1_000_000_000 / self.rate as u128)
                                        .min(u64::MAX as u128)
                                        as u64,
                                ),
                            )
                        })
                    }
                    _ => {
                        state.quality.dropped += value;
                        state.discontinuity();
                        state.time = None;
                    }
                }
            } else {
                state.observe(packet);
                if state.tables.feed(packet)
                    && let Some(services) = state.tables.services()
                {
                    let services: Vec<_> = services.iter().map(|service| {
                        let reason = decoder.reason(service);
                        let mut item = serde_json::json!(service);
                        item["decodable"] = reason.is_none().into();
                        item["why"] = reason.into();
                        item
                    }).collect();
                    let snapshot = serde_json::json!({"network_id":state.tables.network_id,"services":services});
                    if state.services.as_ref() != Some(&snapshot) {
                        state.services = Some(snapshot.clone());
                        self.notes.ctx.note(serde_json::json!({"ts":snapshot}));
                        let mut event = snapshot;
                        event["protocol"] = "ts".into();
                        event["type"] = "services".into();
                        self.bus.publish(Frame::new(
                            self.events.clone(),
                            provenance(&self.last_prov, &self.source),
                            Payload::Event(event),
                        ));
                    }
                }
            }
            if state.batch.len() + PACKET > MAX_BYTES {
                self.flush(state);
            }
            state.batch.extend_from_slice(packet);
        }
        pending.drain(..pending.len() - data.len());
    }

    fn flush(&self, state: &mut State) {
        if state.batch.is_empty() {
            return;
        }
        if let Some(out) = &self.out
            && self.readers() > 0
        {
            let mut prov = provenance(&self.last_prov, &self.source);
            if let Some(time) = state.time {
                prov.span = Span {
                    start_ns: time,
                    end_ns: time,
                };
            }
            let payload = Payload::Ts {
                container: TransportContainer::Mpegts,
                gap: state.gap,
                data: Arc::from(state.batch.as_slice()),
            };
            self.bus.publish(Frame::new(out.clone(), prov, payload));
        }
        state.batch.clear();
        state.gap = false;
    }
}
