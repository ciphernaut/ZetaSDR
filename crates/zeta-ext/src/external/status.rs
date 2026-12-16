//! A program's status, polled over HTTP while it runs (Task 28): `decoder.status`
//! (see [`ProgramStatus`]) names the path and interval of a poll of
//! `http://127.0.0.1:$status_port`, the port the program's own argument took as
//! `$status_port`. The polled JSON is mapped through the block's `fields` into the
//! job's context under `external.status` (a pointer that resolves to nothing, or to
//! `null`, maps to `null`), carrying the time of the last poll that answered, and a
//! field named in `status.events` that changed value makes an event through the row's
//! protocol, holding every mapped field as it was read in that poll (the first value
//! of such a field counts as a change, so a job's events begin with its status:
//! `lock: false`).
//!
//! Every poll failure — a refused connection (the program never bound its port, or
//! exited), a timeout, a body cut short by a read error, a body that is not a JSON
//! object, a body over the cap and a non-200 answer — is noted once per kind under
//! `external.status.failed` and retried at the next interval; it never fails the job.
//! The first good answer clears the note (`failed: null`, with `recovered_at`): a
//! program slow to open its port is not a failed run once it answers.
//! A response in which no mapped pointer resolves is noted once
//! (`external.status.unmatched`) and polling goes on: a program may fail to bind its
//! port and say nothing, or a later version may have renamed its modules, and the
//! note is the only sign of either. A pointer that resolves is a match whatever it
//! holds: a body that answers only in `null`s answered. The poll cannot tell a stale
//! value from a steady one, so nothing is inferred from a value that stays the same.

use super::*;

/// How much of a poll's body is read: the rest is cut off and noted.
const BODY_MAX: usize = 64 * 1024;
/// The bound of one poll: 2 s to connect and 2 s for the whole response, whichever the
/// server does.
const CONNECT_BOUND: Duration = Duration::from_secs(2);

/// One poll of a program's status: what it needs and where it notes and publishes.
pub(super) struct StatusPoller {
    /// The row, for every event's envelope.
    pub(super) row: ModeRow,
    /// The handler whose program runs, named in every event.
    pub(super) handler: String,
    /// The port polled, the one the program's argument took as `$status_port`.
    pub(super) port: u16,
    /// The path polled.
    pub(super) path: String,
    /// The row's poll interval.
    pub(super) every: Duration,
    /// The event fields the polled body is mapped into.
    pub(super) fields: BTreeMap<String, FieldPath>,
    /// The mapped fields watched for a change of value.
    pub(super) events: Vec<String>,
    /// The event output the poll's events reach.
    pub(super) out: StreamId,
    pub(super) bus: Arc<StreamBus>,
    pub(super) source: SourceId,
    /// The last event's provenance, as the run's own events carry.
    pub(super) last_prov: Arc<Mutex<Option<Provenance>>>,
    /// The job's notes, where `external.status` lands.
    pub(super) notes: Arc<Notes>,
    /// The capture a replay job reads, marked on every event.
    pub(super) replay: Option<String>,
}

impl StatusPoller {
    /// Poll until the run ends or the program exits, whichever comes first. One
    /// request at a time: a poll still running when the next is due is not doubled.
    pub(super) async fn run(self, cancel: CancellationToken, exited: CancellationToken) {
        let Ok(client) = reqwest::Client::builder()
            // No redirect is followed: the answer is the program's own.
            .redirect(reqwest::redirect::Policy::none())
            // No proxy is taken: not even one the environment names. The poll
            // stays on the loopback it was pointed at.
            .no_proxy()
            .connect_timeout(CONNECT_BOUND)
            .timeout(CONNECT_BOUND)
            .build()
        else {
            return;
        };
        let url = format!("http://127.0.0.1:{}{}", self.port, self.path);
        // The first poll comes one interval in, so a program still starting is not
        // noted as a failure for the time it takes to bind its port.
        let mut tick =
            tokio::time::interval_at(tokio::time::Instant::now() + self.every, self.every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // The fields of the last poll that answered, watched for a change; the note
        // kinds already noted, and whether the unmatched note was made.
        let mut prior: Option<serde_json::Map<String, Value>> = None;
        let mut noted: Vec<String> = Vec::new();
        let mut unmatched = false;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                // The program's exit ends the poll with it: a run still draining and
                // sweeping the program's files must not go on to meet the port the
                // program left behind and note it a failure in a clean run.
                _ = exited.cancelled() => break,
                _ = tick.tick() => {}
            }
            // A poll already in flight when the run is cancelled, or the program
            // exits, is dropped where it stands: neither the run's own ending
            // nor the program's going is a failure of the program's status.
            let mut response = match tokio::select! {
                biased;
                _ = cancel.cancelled() => break,
                _ = exited.cancelled() => break,
                r = client.get(&url).send() => r,
            } {
                Ok(r) => r,
                Err(e) => {
                    self.note_failure(&e, &mut noted);
                    continue;
                }
            };
            if response.status() != reqwest::StatusCode::OK {
                self.note_kind(format!("http_{}", response.status().as_u16()), &mut noted);
                continue;
            }
            // The body is capped: the remaining budget is checked before each chunk
            // is appended, and the rest is cut off, with the whole response still
            // bounded by the client's own timeout. A chunk that will not fit, and a
            // chunk that cannot be read, both discard the response: whatever bytes
            // arrived are not parsed as a body, only the failure kind is noted.
            let mut body = Vec::new();
            let mut read = false;
            while body.len() <= BODY_MAX {
                let chunk = match tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = exited.cancelled() => break,
                    c = response.chunk() => c,
                } {
                    Ok(Some(c)) => c,
                    Ok(None) => {
                        read = true;
                        break;
                    }
                    Err(e) => {
                        self.note_failure(&e, &mut noted);
                        break;
                    }
                };
                if body.len() + chunk.len() <= BODY_MAX {
                    body.extend_from_slice(&chunk);
                    continue;
                }
                self.note_kind("too_long".into(), &mut noted);
                break;
            }
            if !read {
                continue;
            }
            let Ok(value) = serde_json::from_slice::<Value>(&body) else {
                self.note_kind("not_json".into(), &mut noted);
                continue;
            };
            if !value.is_object() {
                self.note_kind("not_json".into(), &mut noted);
                continue;
            }
            let (fields, any_resolved) = self.map_fields(&value);
            let at = now().0;
            // The first good answer clears the failures the program's start left:
            // SatDump's launcher stages its plugins for a second or more, and the
            // program then loads its own before it opens its port, so the first
            // polls are refused. A refused-then-good run is not a failed one; the
            // recovery keeps its time. A run that never answers keeps its failure.
            if !noted.is_empty() {
                noted.clear();
                let mut members = serde_json::Map::new();
                members.insert("failed".into(), Value::Null);
                members.insert("recovered_at".into(), Value::from(at));
                self.notes.merge("status", members);
            }
            // The `unmatched` note below cannot fire for the shipped SatDump rows:
            // every SatDump answer carries `/timeout_left`, which each row maps as
            // `remaining_s`, so at least one declared pointer always resolves.
            if !any_resolved && !unmatched {
                unmatched = true;
                let mut members = serde_json::Map::new();
                members.insert("unmatched".into(), Value::Bool(true));
                self.notes.merge("status", members);
            }
            let changed = match &prior {
                None => self.events.iter().any(|e| !fields[e].is_null()),
                Some(p) => self.events.iter().any(|e| p.get(e) != fields.get(e)),
            };
            let prior_fields = fields.clone();
            let mut members = fields.clone();
            members.insert("at".into(), Value::from(at));
            self.notes.merge("status", members);
            if changed {
                let prov = provenance(&self.last_prov, &self.source);
                let mut ev = zeta_core::modes::summary::envelope(
                    &self.row,
                    &self.handler,
                    at,
                    Value::Object(fields),
                );
                zeta_core::modes::summary::mark_replay(&mut ev, self.replay.as_deref());
                self.bus
                    .publish(Frame::new(self.out.clone(), prov, Payload::Event(ev)));
            }
            prior = Some(prior_fields);
        }
    }

    /// The polled body mapped through the block's `fields`: for each field the first
    /// JSON pointer that resolves to a non-null value wins, cloned (a string result
    /// stripped of the path's `trim` characters at both ends, as the program's own
    /// output is read); a field no pointer resolves to maps to `null`, which is not a
    /// failure. The second return says whether any pointer resolved at all: a pointer
    /// that resolves to `null` is a match with a `null` value, and only a body in
    /// which no pointer of any field resolves is an unmatched one.
    fn map_fields(&self, body: &Value) -> (serde_json::Map<String, Value>, bool) {
        let mut any_resolved = false;
        let fields = self
            .fields
            .iter()
            .map(|(key, path)| {
                let mut found = None;
                for pointer in path.pointers() {
                    if let Some(v) = body.pointer(pointer) {
                        any_resolved = true;
                        if !v.is_null() {
                            found = Some(v);
                            break;
                        }
                    }
                }
                let v = match found {
                    Some(Value::String(s)) if path.trim().is_some() => {
                        let t = path.trim().expect("the trim");
                        Value::from(s.trim_matches(|c| t.contains(c)))
                    }
                    Some(v) => v.clone(),
                    None => Value::Null,
                };
                (key.clone(), v)
            })
            .collect();
        (fields, any_resolved)
    }

    /// Note a failed poll once per kind of failure, and retry at the next interval: it
    /// never fails the job.
    fn note_failure(&self, e: &reqwest::Error, noted: &mut Vec<String>) {
        let kind = if e.is_timeout() {
            "timeout"
        } else if e.is_connect() {
            "refused"
        } else {
            "error"
        };
        self.note_kind(kind.into(), noted);
    }

    /// Note `kind` under `external.status.failed`, once.
    fn note_kind(&self, kind: String, noted: &mut Vec<String>) {
        if noted.contains(&kind) {
            return;
        }
        noted.push(kind.clone());
        // Failure kinds add up: the note carries every kind the poll has met,
        // not the latest alone, so a run that fails one way and then another
        // keeps both notes.
        let failed: serde_json::Map<String, Value> = noted
            .iter()
            .map(|k| (k.clone(), Value::Bool(true)))
            .collect();
        let mut members = serde_json::Map::new();
        members.insert("failed".into(), Value::Object(failed));
        self.notes.merge("status", members);
    }
}
