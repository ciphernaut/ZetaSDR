//! Launching jobs: lease, spawn stages, supervise, and the IQ forwarders.
//! Attached jobs launch here too, without the radio; the `scan` job is in
//! [`super::scan`], the `identify` job's controller in [`super::identify`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use tokio::sync::OwnedMutexGuard;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::task::{AbortHandle, JoinHandle, JoinSet};
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;

use super::origin::WriteNow;
use super::persist::{now, persist};
use super::{
    Inner, JobEntry, JobOutput, LogFile, NodeError, ring_seconds_for, source_fault_reason, watch,
};
use crate::graph::{self, Graph, GraphError, NodeId};
use crate::job::{JobRecord, JobState};
use crate::lease::LeaseError;
use crate::modes::{Identity, ModeRegistry, Station};
use crate::ops::{JobKind, local_hardware};
use crate::packet_capture::PACKET_CAPTURE_KIND;
use crate::port::{IqReceiver, Port, Tuning};
use crate::ring::IqRing;
use crate::stage::{Stage, StageContext, StageError, StageSpec};
use crate::stream::{Frame, Payload, StreamBus};
use crate::stream_in::STREAM_IN_KIND;
use crate::types::{JobId, Provenance, SourceId, Span, StreamId, StreamKind, Timestamp};

/// How long the rest of a draining job (one on no radio and no input job) may run after
/// its first stage ended cleanly, before the supervisor cancels it, ms.
pub const DRAIN_TIMEOUT_MS: u64 = 2000;

/// [`DRAIN_TIMEOUT_MS`] for a replay (a record with `replay`), ms: past a program's exit
/// grace and its events' drain, so its decoder finishes the recording.
pub const REPLAY_DRAIN_TIMEOUT_MS: u64 = 8000;

/// The drain bound a graph's own finish asks set: the largest grace a program of the
/// graph may be given to finish within — the `finish` block's `grace_ms` of every
/// `external_decode` node's program (the row's own handler when the node names none) —
/// plus the drain of what it writes past its exit ([`DRAIN_TIMEOUT_MS`]). `None` when
/// no decoder of the graph asks. A draining job's supervisor cancels what is still
/// running at its drain's bound, so a grace the bound fell inside would cut the ask it
/// was given — its program killed mid-finish rather than waited out — the bound takes
/// the larger of the two.
fn finish_drain_ms(graph: &Graph, modes: &ModeRegistry) -> Option<u64> {
    graph
        .nodes
        .iter()
        .filter(|n| n.kind == "external_decode")
        .filter_map(|n| {
            let mode = n.params.get("mode")?.as_str()?;
            let own = modes.get(mode)?.own_handler();
            let handler = n
                .params
                .get("handler")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(&own);
            let finish = modes.program_block(mode, handler)?.finish?;
            Some(finish.grace_ms + DRAIN_TIMEOUT_MS)
        })
        .max()
}

/// A draining job's stage tasks with the streams each outputs to.
pub(super) type Drain = HashMap<tokio::task::Id, Vec<StreamId>>;

/// A job's graph stage tasks, each with its node's kind and its abort handle: those
/// [`supervise`] abandons when they have not ended within [`super::STOP_BOUND`] of the
/// run's cancel.
pub(super) type Bounded = HashMap<tokio::task::Id, (String, AbortHandle)>;

/// A replay's count of the events it decoded, and the tees that count them (see
/// [`Inner::tee_replay`]).
#[derive(Default)]
pub(super) struct ReplayTally {
    events: Arc<AtomicU64>,
    tees: Vec<JoinHandle<()>>,
}

/// What [`supervise`] ends with a job's stage tasks.
pub(super) struct Ending {
    /// The job's streams, unregistered at the end.
    pub(super) streams: Vec<StreamId>,
    /// A draining job's stage tasks and the drain's bound, ms.
    pub(super) drain: Option<(Drain, u64)>,
    /// The job's proposal watchers.
    pub(super) watchers: Vec<JoinHandle<()>>,
    /// A replay's count of what it decoded.
    pub(super) tally: Option<ReplayTally>,
    /// The job's graph stage tasks, bounded at its stop. A controller's task (a watch's,
    /// an identify's) is not among them: its end stops the jobs it started, which it is
    /// left to finish.
    pub(super) bounded: Bounded,
    /// The graph's stage tasks with a downstream edge: their outputs feed another stage,
    /// which must read what they wrote before it ends (see [`supervise_run`]).
    pub(super) downstream: HashSet<tokio::task::Id>,
}

impl Ending {
    /// Only `streams`: a job that does not drain, watch for proposals or replay, and runs
    /// no graph stage (a controller job's).
    pub(super) fn streams(streams: Vec<StreamId>) -> Self {
        Self {
            streams,
            drain: None,
            watchers: Vec::new(),
            tally: None,
            bounded: HashMap::new(),
            downstream: HashSet::new(),
        }
    }
}

/// What a launch under the source's gate leaves for once the gate is released
/// (see [`Inner::launch_gated`]): each takes the gate itself.
#[must_use]
pub(crate) enum AfterGate {
    Nothing,
    /// Relaunch the elastic jobs on `source` but `except`: the launch tuned it.
    Relaunch {
        source: SourceId,
        except: Option<JobId>,
    },
    /// Stop the elastic jobs on the source: a scan took it.
    StopElastic(SourceId),
}

impl Inner {
    /// [`Inner::launch_gated`] without a held gate, running its [`AfterGate`].
    pub(super) async fn launch(self: &Arc<Self>, rec: JobRecord) -> Result<(), NodeError> {
        let (r, after) = self.launch_gated(rec, None, None).await;
        self.after_gate(after).await;
        r
    }

    /// Run what a gated launch left for after the gate. Never under the gate.
    pub(super) async fn after_gate(self: &Arc<Self>, after: AfterGate) {
        match after {
            AfterGate::Nothing => {}
            AfterGate::Relaunch { source, except } => {
                let _ = self.relaunch_elastic(&source, except.as_ref()).await;
            }
            AfterGate::StopElastic(source) => self.stop_elastic(&source).await,
        }
    }

    /// Validate, lease, record as `Running`, persist, then spawn the job's tasks.
    /// On error nothing is recorded and no lease is held. A built-in kind's graph
    /// expanded for another rate than the leased capture is re-expanded first
    /// (see [`Inner::fit_capture`]). An elastic job joins the capture and follows
    /// it (see [`Inner::follow_capture`]); a rigid one that tuned the port then
    /// relaunches the elastic jobs there ([`Inner::relaunch_elastic`]).
    ///
    /// An attached job (`rec.input`) never touches the radio: no port, lease, tune,
    /// bank or IQ stream. Its `stream_in` nodes are first pointed at the input job's
    /// current stream of their kind (a rider's graph built again for the input's
    /// channel), and its `packet_capture` nodes given the input's id, centre and mode
    /// row ([`Inner::point_attached`]; `InputNotRunning`, `NoAudioStream`,
    /// `NoPacketStream` or `NoChannelStream` otherwise), so a resumed attached job reads
    /// the resumed input. A `mix` has no input and no port
    /// either: its stage finds its audio through [`Inner::mix_inputs`].
    ///
    /// With `gate` (the source's gate, held by the caller) the lease is taken
    /// under it and nothing here takes the gate: the relaunch of the elastic jobs
    /// a tune moved (or a scan's stop of them) is returned instead, for the
    /// caller to run with [`Inner::after_gate`] once it drops the guard.
    ///
    /// `modes` is the registry the start read when it resolved the record's
    /// options: the launch checks them against it, never against a registry a
    /// reload swapped in between. `None` only where no start resolved them (a
    /// resume, a retry: the registry as it stands).
    pub(super) async fn launch_gated(
        self: &Arc<Self>,
        rec: JobRecord,
        gate: Option<&OwnedMutexGuard<()>>,
        modes: Option<&Arc<ModeRegistry>>,
    ) -> (Result<(), NodeError>, AfterGate) {
        self.launch_replacing(rec, gate, &[], modes).await
    }

    /// [`Inner::launch_gated`] of a scan with the `replace` holders a `job_start`
    /// named (`gate` held whenever it names any): stopped under `gate` only when
    /// the scan takes the stepped path, never for a sweep its source grants
    /// ([`Inner::launch_scan`]). Any other kind is launched with none.
    pub(super) async fn launch_replacing(
        self: &Arc<Self>,
        rec: JobRecord,
        gate: Option<&OwnedMutexGuard<()>>,
        replace: &[JobId],
        modes: Option<&Arc<ModeRegistry>>,
    ) -> (Result<(), NodeError>, AfterGate) {
        let mut after = AfterGate::Nothing;
        let r = self
            .launch_inner(rec, gate, replace, modes, &mut after)
            .await;
        if r.is_err() {
            match &mut after {
                // The port moved and the new job did not start: every elastic job follows.
                AfterGate::Relaunch { except, .. } => *except = None,
                // No scan holds the source: the elastic jobs may stay.
                AfterGate::StopElastic(_) => after = AfterGate::Nothing,
                AfterGate::Nothing => {}
            }
        }
        (r, after)
    }

    async fn launch_inner(
        self: &Arc<Self>,
        mut rec: JobRecord,
        gate: Option<&OwnedMutexGuard<()>>,
        replace: &[JobId],
        modes: Option<&Arc<ModeRegistry>>,
        after: &mut AfterGate,
    ) -> Result<(), NodeError> {
        debug_assert!(
            replace.is_empty() || rec.kind == JobKind::Scan.name(),
            "only a scan launch stops the holders a replace names"
        );
        let port = match rec.input.clone() {
            Some(input) => {
                self.point_attached(&mut rec, &input)?;
                #[cfg(feature = "test-fixtures")]
                crate::test_fixtures::pause_on("attach_launch", self.pause_key).await;
                None
            }
            None if rec.leaseless() => None,
            None => {
                let port = self.ports.read().unwrap().get(&rec.source).cloned();
                let port = port.ok_or_else(|| NodeError::UnknownSource(rec.source.clone()))?;
                if rec.kind == JobKind::Scan.name() {
                    return self.launch_scan(rec, port, gate, replace, after).await;
                }
                if rec.kind == JobKind::Identify.name() {
                    return self.launch_identify(rec, port, gate, after).await;
                }
                if rec.kind == JobKind::Choose.name() {
                    return self.launch_choose(rec, port, gate, after).await;
                }
                Some(port)
            }
        };
        // The handler that runs now: the record's while it is ready, else a chosen one
        // chosen again (noted, the graph expanded for it below) and a named one failed.
        self.rehandle(&mut rec)?;
        // A graph stored before the squelch gets its params (persisted with the record).
        crate::ops::fill_squelch_params(&mut rec.graph);
        let mut stages = self.stages(&rec.graph)?;
        let mut bank = None;
        // The receiver's DC (the capture's centre) for a job on a local hardware source.
        let mut dc_hz = None;
        if let Some(port) = &port {
            // Without `gate` the source's gate is held only inside `ensure_tuned`.
            let leased = match gate {
                Some(g) => {
                    self.leases
                        .ensure_locked(port.as_ref(), rec.id.clone(), rec.tuning, rec.elastic, g)
                        .await
                }
                None => {
                    self.leases
                        .ensure_tuned(port.as_ref(), rec.id.clone(), rec.tuning, rec.elastic)
                        .await
                }
            };
            // A tune the port refused is the source's failure: named after it, as a
            // job that failed on the faulted source is (a conflict stays a conflict).
            let (granted, tuned) = leased.map_err(|e| match e {
                LeaseError::Port(e) => {
                    // Before the caller stamps the failure's end (a resume, a recovery).
                    self.note_fault_if_faulted(&rec.source);
                    NodeError::SourcePort(rec.source.clone(), e)
                }
                e => NodeError::Lease(e),
            })?;
            // Only a rigid request tunes a port elastic jobs follow (an elastic one
            // tunes only an unheld port), so a relaunch never relaunches again.
            if tuned && !rec.elastic {
                *after = AfterGate::Relaunch {
                    source: rec.source.clone(),
                    except: Some(rec.id.clone()),
                };
            }
            if rec.elastic
                && let Err(e) =
                    self.follow_capture(&mut rec, port.current().unwrap_or(granted), &mut stages)
            {
                self.release_unless_live(&rec.id);
                return Err(e);
            }
            let capture = port.current();
            dc_hz = capture
                .filter(|_| local_hardware(port.capabilities()))
                .map(|b| b.center_hz.0);
            // A built-in graph expanded for another rate than the capture the lease
            // left the port at (a resume, or a rate change since the expand) is
            // expanded again for this one; the record below persists it.
            if let Some(band) = capture
                && let Err(e) = self.fit_capture(&mut rec, band, &mut stages)
            {
                self.release_unless_live(&rec.id);
                return Err(e);
            }
            // The bank for the band the lease left the port at, so the stages
            // never subscribe to one made for a band the port has left.
            bank = match capture {
                Some(band) => self.sync_bank(&rec.source, band),
                None => self
                    .banks
                    .lock()
                    .unwrap()
                    .get(&rec.source)
                    .and_then(|s| s.bank.clone()),
            };
        }
        // The options the graph's decoders name, resolved at the one place every launch
        // route passes — after the re-expansion above, so a rechosen handler's graph
        // carries the options it resolved; the record's own already-resolved ones stay
        // as they are, a whole graph's (an operator's, written by an older node) are
        // checked and their defaults filled in. The registry is the one the start
        // resolved them against (`modes`), never a newer one a reload swapped in.
        #[cfg(feature = "test-fixtures")]
        crate::test_fixtures::pause_on("launch_options", self.pause_key).await;
        let modes = modes.cloned().unwrap_or_else(|| self.modes());
        if let Err(e) = crate::ops::check_external_options(&mut rec.graph, &modes) {
            self.release_unless_live(&rec.id);
            return Err(NodeError::Expand(e));
        }
        // A record written before options (its map empty, nothing given): the resolved
        // values the graph now carries are the job's own from this launch on, written
        // into the record so a later relaunch keeps them — and a later default change
        // on the row changes nothing for this job. `record_running` persists the map.
        if rec.options.is_empty() && !rec.options_given {
            let resolved = rec
                .graph
                .nodes
                .iter()
                .filter(|n| n.kind == "external_decode")
                .find_map(|n| {
                    n.params.get("options").and_then(|o| {
                        serde_json::from_value::<BTreeMap<String, serde_json::Value>>(o.clone())
                            .ok()
                    })
                })
                .unwrap_or_default();
            rec.options = resolved;
        }
        let id = rec.id.clone();
        // Weak: a running stage's note never keeps the node alive.
        let (inner, job) = (Arc::downgrade(self), id.clone());
        let (mix_node, mix_job) = (inner.clone(), id.clone());
        // The row the job's kind expands from, for the events' envelope; a row that is
        // not ready never got this far (the expand refused it).
        let mode = self
            .expandable_kind(&rec.kind)
            .and_then(|k| k.mode_row(&modes).ok().flatten())
            .map(|row| Arc::new(row.clone()));
        // A rigid job on a radio keeps to its own band inside a wider capture.
        let band = (port.is_some() && !rec.elastic).then(|| {
            let (c, half) = (rec.tuning.center_hz.0, rec.tuning.bandwidth_hz.0 / 2);
            [c.saturating_sub(half), c + half]
        });
        let ctx = StageContext {
            bank,
            mode: mode.clone(),
            dc_hz,
            band,
            station: self.station.lock().unwrap().clone(),
            bursts: Some(self.bursts.clone()),
            packets: Some(self.packets.clone()),
            artefacts: Some(self.artefacts.clone()),
            replay: rec.replay.clone(),
            ..StageContext::new(streams_source(&rec))
        }
        .with_note(Arc::new(move |v| {
            if let Some(inner) = inner.upgrade() {
                let _ = inner.context_merge(&job, v);
            }
        }))
        .with_mix_inputs(Arc::new(move || {
            mix_node
                .upgrade()
                .map(|inner| inner.mix_inputs(&mix_job))
                .unwrap_or_default()
        }));
        // An attached job reads its input's held flag (`JobEntry::held`) on each call, so
        // a hold lifted (or set) while it runs is seen without a restart, and a held input
        // forgotten as it stops (an owned job) stays held for what its transcriber kept.
        let ctx = match rec.input.as_ref().and_then(|input| self.held_flag(input)) {
            Some(flag) => ctx.with_held(Arc::new(move || {
                flag.load(std::sync::atomic::Ordering::SeqCst)
            })),
            None => ctx,
        };

        let token = self.shutdown.child_token();
        let graph = rec.graph.clone();
        // A `transcribe` job's record for its transcript tees (see `tee_transcripts`); not
        // one attached to a replay: `transcripts.log` keeps what was heard on the air.
        let tee =
            (rec.kind == JobKind::Transcribe.name() && rec.replay.is_none()).then(|| rec.clone());
        // A `bits` or `graph` job's or a mode row's job's record for its watch (proposals,
        // the row's first proof: see `super::propose::watch_for_proposals`).
        let proposer = super::propose::watches(self, &rec).then(|| rec.clone());
        // A job whose mode row declares `subject.identity` or `subject.station`: its record
        // and the rules, for its rules tees (see `tee_rules`). A replay has none: it
        // confirms no origin and tallies no station.
        let rules = mode
            .as_ref()
            .and_then(|m| m.subject.as_ref())
            .filter(|s| rec.replay.is_none() && (s.identity.is_some() || s.station.is_some()))
            .map(|s| (rec.clone(), s.identity.clone(), s.station.clone()));
        // A `watch`'s controller runs beside its stages (see `super::watch`).
        let watch =
            (rec.kind == JobKind::Watch.name()).then(|| (watch::Seed::of(&rec), rec.tuning));
        let attached = rec.input.is_some();
        // A job whose program has a finish grace drains when a stage ends, as does one
        // on no radio and no input job (see `supervise`): a source that ends closes a
        // stage on a job that may still hold a source's lease, and the program it feeds
        // must be given the ask its row declares before the run is cancelled under it.
        // The scope stops there: a live job on a source whose program has a downstream
        // edge but no `finish` block does not drain. Its clean exit has no drain map,
        // so `supervise` cancels at once and the consumer is cut off mid-buffer
        // (TODO.md keeps it).
        let finish_bound = finish_drain_ms(&rec.graph, &modes);
        let drains = !attached && (rec.leaseless() || finish_bound.is_some());
        let drain_ms = match rec.replay {
            Some(_) => REPLAY_DRAIN_TIMEOUT_MS,
            None => DRAIN_TIMEOUT_MS,
        }
        .max(finish_bound.unwrap_or(0));
        // A replay counts what it decodes, for the note it ends with; a job attached to
        // one (a replay by its input's mark) replays nothing itself and notes nothing.
        let mut tally = (rec.replay.is_some() && !attached).then(ReplayTally::default);
        // On error the port moved anyway: `launch_gated` relaunches every elastic job.
        let (prov, run, ended) = self.record_running(rec, &token)?;
        // What the row carries, in the job's context at every start and relaunch.
        if let Some(c) = mode.as_ref().and_then(|m| m.content) {
            let _ = self.context_merge(&id, serde_json::json!({ "content": c.word() }));
        }

        // One stream per edge; a node with no incoming edge whose stage takes input
        // reads the job's IQ stream (a job on the radio only). Each node's outputs get
        // streams by `node_outputs`.
        // An edge takes the output slot `node_outputs` gives it (the n-th edge of a kind
        // leaving a node takes the n-th slot of that kind), and with it the slot's role.
        let edge_roles: Vec<Option<&'static str>> = graph
            .edges
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let (n, st) = graph
                    .nodes
                    .iter()
                    .zip(&stages)
                    .find(|(n, _)| n.id == e.from)?;
                let nth = graph.edges[..i]
                    .iter()
                    .filter(|o| o.from == e.from && o.kind == e.kind)
                    .count();
                let at = st
                    .outputs_for(&n.params)
                    .iter()
                    .enumerate()
                    .filter(|(_, k)| **k == e.kind)
                    .nth(nth)?
                    .0;
                st.output_roles(&n.params).get(at).copied().flatten()
            })
            .collect();
        // Whether an edge's role is a voice of its stage's own (see `Stage::voice_roles`).
        let edge_voices: Vec<bool> = graph
            .edges
            .iter()
            .zip(&edge_roles)
            .map(|(e, role)| {
                let Some(role) = role else { return false };
                graph
                    .nodes
                    .iter()
                    .zip(&stages)
                    .find(|(n, _)| n.id == e.from)
                    .is_some_and(|(n, st)| st.voice_roles(&n.params).contains(role))
            })
            .collect();
        let edge_streams: Vec<_> = graph
            .edges
            .iter()
            .zip(&edge_roles)
            .map(|(e, role)| {
                let from = graph.nodes.iter().find(|n| n.id == e.from);
                register_event_stream(
                    &self.bus,
                    from.map_or("", |n| n.kind.as_str()),
                    e.kind,
                    *role,
                    prov.clone(),
                )
            })
            .collect();
        let roots = graph.nodes.iter().zip(&stages).any(|(n, st)| {
            !st.spec().inputs.is_empty() && !graph.edges.iter().any(|e| e.to == n.id)
        });
        let iq = (roots && port.is_some()).then(|| self.bus.register(StreamKind::Iq, prov.clone()));
        let blind = iq.is_none() && watch.is_none() && !attached;
        let mut streams: Vec<StreamId> = edge_streams.iter().cloned().chain(iq.clone()).collect();
        // The stream leaving the root `channel` node: what a rider of this job reads.
        let channel_out = crate::ops::root_channel_edge(&graph).map(|i| edge_streams[i].clone());
        // The job's output streams (no edge consumes them), in graph order: what a job
        // attached to this one can read.
        let mut job_outputs: Vec<JobOutput> = Vec::new();
        // The nodes with no outputs (a sink): an edge into one is still an output of
        // the job, so the sink does not hide the events it is fed from `stream tail`
        // and from the watch's silence check.
        let sinks: HashSet<&NodeId> = graph
            .nodes
            .iter()
            .zip(&stages)
            .filter(|(_, st)| st.spec().outputs.is_empty())
            .map(|(n, _)| &n.id)
            .collect();
        let mut set = JoinSet::new();
        let mut drain: Drain = HashMap::new();
        let mut downstream: HashSet<tokio::task::Id> = HashSet::new();
        let mut bounded: Bounded = HashMap::new();
        // The proposal watchers, awaited by `supervise` before the session record.
        let mut watchers = Vec::new();
        for (n, stage) in graph.nodes.iter().zip(stages) {
            let mut inputs = Vec::new();
            let mut leaving: Vec<(StreamKind, StreamId)> = Vec::new();
            let roles = stage.output_roles(&n.params);
            let voices = stage.voice_roles(&n.params);
            // This node's job outputs: its edges into a sink, then its own streams.
            let first_output = job_outputs.len();
            for (((e, sid), role), voice) in graph
                .edges
                .iter()
                .zip(&edge_streams)
                .zip(&edge_roles)
                .zip(&edge_voices)
            {
                if e.to == n.id {
                    inputs.push(self.bus.subscribe(sid).expect("registered"));
                }
                if e.from == n.id {
                    leaving.push((e.kind, sid.clone()));
                    if sinks.contains(&e.to) {
                        job_outputs.push(JobOutput {
                            kind: e.kind,
                            id: sid.clone(),
                            role: *role,
                            voice: *voice,
                            node: Some(n.id.clone()),
                        });
                    }
                }
            }
            if inputs.is_empty()
                && !stage.spec().inputs.is_empty()
                && let Some(sid) = &iq
            {
                inputs.push(self.bus.subscribe(sid).expect("registered"));
            }
            let before = job_outputs.len();
            let kinds = stage.outputs_for(&n.params);
            let outputs = node_outputs(stage.spec(), &kinds, leaving, |at, k| {
                let role = roles.get(at).copied().flatten();
                let sid = register_event_stream(&self.bus, &n.kind, k, role, prov.clone());
                streams.push(sid.clone());
                job_outputs.push(JobOutput {
                    kind: k,
                    id: sid.clone(),
                    role,
                    voice: role.is_some_and(|r| voices.contains(&r)),
                    node: Some(n.id.clone()),
                });
                sid
            });
            // Subscribed before the stage runs, so its first event is not missed.
            if let Some(rec) = &tee {
                self.tee_transcripts(rec, &pairs(&job_outputs[before..]));
            }
            if let Some(rec) = &proposer {
                watchers.extend(super::propose::watch_for_proposals(
                    self,
                    rec,
                    &pairs(&job_outputs[first_output..]),
                    &token,
                ));
            }
            if let Some((rec, identity, station)) = &rules {
                let rules = (identity.clone(), station.clone());
                self.tee_rules(rec, run, rules, &pairs(&job_outputs[before..]), &token);
            }
            if let Some(tally) = &mut tally {
                self.tee_replay(tally, &pairs(&job_outputs[first_output..]), &token);
            }
            let fed = graph.edges.iter().any(|e| e.from == n.id);
            let ids: Vec<StreamId> = outputs.into_iter().map(|(_, s)| s).collect();
            let own = ids.clone();
            let (params, bus, cancel) = (n.params.clone(), self.bus.clone(), token.clone());
            let ctx = ctx.clone();
            let running = StageRunning::new(self.stages.clone());
            let task = set.spawn(async move {
                let _running = running;
                stage.run(params, inputs, ids, bus, cancel, ctx).await
            });
            drain.insert(task.id(), own);
            if fed {
                downstream.insert(task.id());
            }
            bounded.insert(task.id(), (n.kind.clone(), task));
        }
        if let (Some((seed, tuning)), Some(port)) = (watch, &port) {
            // The controller reads `detect`'s events and publishes its own beside them.
            let out = job_outputs
                .iter()
                .find(|o| o.kind == StreamKind::Event)
                .map(|o| o.id.clone());
            let rx = out.as_ref().and_then(|s| self.bus.subscribe(s));
            if let (Some(out), Some(rx)) = (out, rx) {
                let run = watch::Run::new(
                    id.clone(),
                    port.clone(),
                    tuning,
                    prov.clone(),
                    out,
                    rx,
                    token.clone(),
                    seed,
                );
                let running = StageRunning::new(self.stages.clone());
                let body = watch::watch_loop(self.clone(), run);
                set.spawn(async move {
                    let _running = running;
                    body.await
                });
            }
        }
        if let (Some(sid), Some(port)) = (iq, &port) {
            let rx = port.subscribe();
            let running = StageRunning::new(self.stages.clone());
            let forward = forward_iq(self.bus.clone(), prov, sid, port.clone(), rx, token.clone());
            set.spawn(async move {
                let _running = running;
                forward.await
            });
        }
        let h = tokio::spawn(supervise(
            self.clone(),
            id.clone(),
            (run, ended),
            port,
            set,
            token,
            Ending {
                streams,
                drain: drains.then_some((drain, drain_ms)),
                watchers,
                downstream,
                tally,
                bounded,
            },
        ));
        if let Some(e) = self.jobs.lock().unwrap().get_mut(&id)
            && e.run == run
        {
            e.done = Some(h);
            e.outputs = job_outputs;
            e.channel = channel_out;
            e.blind = blind;
        }
        Ok(())
    }

    /// Append every `transcript` event of `rec`'s `Event` outputs among `outputs`
    /// to `transcripts.log` (with the record's `job`, `input`, `stream`, the voice of the
    /// input it reads or `null`, `source` and tuning), one task per output, each
    /// subscribed before this returns. A tee ends when its stream is closed, at the
    /// job's end, after it has taken what is buffered: not on the job's cancel, so a
    /// line a stage releases while it winds down is kept. It is not one of the job's
    /// stages, so it never ends the job. It holds the node's awaited shutdown
    /// ([`Inner::hold_shutdown`]) until it ends, so [`super::Node::shutdown`] waits for
    /// that last line, up to its bound. A lag is recorded once per tee in
    /// `persist_errors`.
    pub(super) fn tee_transcripts(
        self: &Arc<Self>,
        rec: &JobRecord,
        outputs: &[(StreamKind, StreamId)],
    ) {
        for (_, sid) in outputs.iter().filter(|(k, _)| *k == StreamKind::Event) {
            let Some(mut rx) = self.bus.subscribe(sid) else {
                continue;
            };
            let job = serde_json::json!({
                "job": rec.id.0,
                "input": rec.input.as_ref().map(|j| j.0.clone()),
                "stream": rec.stream,
                "source": rec.source.0,
                "center_hz": rec.tuning.center_hz.0,
                "bandwidth_hz": rec.tuning.bandwidth_hz.0,
            });
            let id = rec.id.clone();
            // Weak: a tee never keeps the node alive.
            let inner = Arc::downgrade(self);
            let running = TeeRunning::new(self.tees.clone());
            let hold = self.hold_shutdown(&id);
            tokio::spawn(async move {
                let _running = running;
                let _hold = hold;
                let mut lagged = false;
                let log = |frame: Frame| {
                    if let (Some(inner), Some(line)) =
                        (inner.upgrade(), transcript_line(&job, &frame))
                    {
                        inner.log_line(LogFile::Transcripts, &line);
                    }
                };
                // Ends when the stream closes; what is buffered is read first.
                loop {
                    match rx.recv().await {
                        Ok(frame) => log(frame),
                        Err(RecvError::Lagged(n)) => {
                            if !std::mem::replace(&mut lagged, true)
                                && let Some(inner) = inner.upgrade()
                            {
                                inner.persist_errors.lock().unwrap().push(format!(
                                    "transcripts.log: job {}: {n} events skipped",
                                    id.0
                                ));
                            }
                        }
                        Err(RecvError::Closed) => return,
                    }
                }
            });
        }
    }

    /// Evaluate the events of run `run` of `rec`'s `Event` outputs among `outputs` against
    /// the row's subject rules, one task per output, each subscribed before this returns.
    /// The job's own `origin` events are passed over.
    ///
    /// `identity` (design 4.6 of plan 32): an event whose `identity.field` holds a
    /// non-blank string ([`super::origin::identity_value`]) is handed to
    /// [`Inner::confirm_origin`], which confirms the kept origins it matches; a mismatch,
    /// or a value that already confirmed every origin it matches in the context kept now,
    /// changes nothing (so a repeat publishes nothing, and a fresh lookup is confirmed
    /// again).
    ///
    /// `station` (design 4.4 of plan 35): an event that counts
    /// ([`super::origin::station_frame`]) is counted into the job's tally
    /// ([`Inner::note_station`]), at the event's `t_ns` (else its frame's span start), and
    /// written now ([`Inner::write_stations`]) or the job's one timer armed
    /// ([`Inner::arm_stations`]) as the throttle decides. The end-of-run flush is the
    /// supervisor's: a tee ends on `token` first and never sees the run's last frames.
    ///
    /// A tee ends when its stream is unregistered at the job's end or on `token`; it never
    /// ends the job, and a lag only skips events.
    pub(super) fn tee_rules(
        self: &Arc<Self>,
        rec: &JobRecord,
        run: u64,
        (identity, station): (Option<Identity>, Option<Station>),
        outputs: &[(StreamKind, StreamId)],
        token: &CancellationToken,
    ) {
        for (_, sid) in outputs.iter().filter(|(k, _)| *k == StreamKind::Event) {
            let Some(mut rx) = self.bus.subscribe(sid) else {
                continue;
            };
            let (id, source, token) = (rec.id.clone(), rec.source.clone(), token.clone());
            let (identity, station) = (identity.clone(), station.clone());
            // Weak: a tee never keeps the node alive.
            let inner = Arc::downgrade(self);
            tokio::spawn(async move {
                loop {
                    let frame = tokio::select! {
                        biased;
                        _ = token.cancelled() => return,
                        r = rx.recv() => match r {
                            Ok(frame) => frame,
                            Err(RecvError::Lagged(_)) => continue,
                            Err(RecvError::Closed) => return,
                        },
                    };
                    let Payload::Event(v) = &frame.payload else {
                        continue;
                    };
                    if v.get("protocol").and_then(|p| p.as_str()) == Some("origin") {
                        continue;
                    }
                    let confirm = identity.as_ref().and_then(|i| {
                        let value = v
                            .get(&i.field)
                            .and_then(|f| super::origin::identity_value(i, f))?;
                        Some((i, value))
                    });
                    let counted = station
                        .as_ref()
                        .and_then(|s| super::origin::station_frame(s, v));
                    if confirm.is_none() && counted.is_none() {
                        continue;
                    }
                    let Some(node) = inner.upgrade() else {
                        return;
                    };
                    if let Some((i, value)) = confirm {
                        node.confirm_origin(&id, &source, &i.field, &value);
                    }
                    let Some((key, grade)) = counted else {
                        continue;
                    };
                    let t = v
                        .get("t_ns")
                        .and_then(|t| t.as_u64())
                        .map_or(frame.provenance.span.start_ns, Timestamp);
                    match node.note_station(&id, run, &key, grade, t) {
                        WriteNow::Now => {
                            node.write_stations(&id, run, &source);
                        }
                        WriteNow::Arm(after) => Inner::arm_stations(
                            inner.clone(),
                            (id.clone(), run, source.clone()),
                            token.clone(),
                            after,
                        ),
                        WriteNow::Later => {}
                    }
                }
            });
        }
    }

    /// Count into `tally` the events a replay decoded on its `Event` outputs among
    /// `outputs`: the payloads with both `replay` and `handler` (the envelope's events;
    /// `capture_in`'s `segment` events and bare diagnostics carry no `handler`). One task
    /// per output, each subscribed before this returns and kept in `tally` for the
    /// supervisor to await. A tee ends when its stream is unregistered, or on `token`
    /// once it has counted what is buffered; a lag only skips events.
    pub(super) fn tee_replay(
        &self,
        tally: &mut ReplayTally,
        outputs: &[(StreamKind, StreamId)],
        token: &CancellationToken,
    ) {
        for (_, sid) in outputs.iter().filter(|(k, _)| *k == StreamKind::Event) {
            let Some(mut rx) = self.bus.subscribe(sid) else {
                continue;
            };
            let (events, token) = (tally.events.clone(), token.clone());
            let count = move |frame: Frame| {
                if let Payload::Event(v) = &frame.payload
                    && v.get("replay").is_some()
                    && v.get("handler").is_some()
                {
                    events.fetch_add(1, Ordering::Relaxed);
                }
            };
            tally.tees.push(tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        r = rx.recv() => match r {
                            Ok(frame) => count(frame),
                            Err(RecvError::Lagged(_)) => continue,
                            Err(RecvError::Closed) => return,
                        },
                        _ = token.cancelled() => loop {
                            match rx.try_recv() {
                                Ok(frame) => count(frame),
                                Err(TryRecvError::Lagged(_)) => continue,
                                Err(TryRecvError::Empty | TryRecvError::Closed) => return,
                            }
                        },
                    }
                }
            }));
        }
    }

    /// Append every event frame of `source`'s feed (every event of every job on it,
    /// as a page watching the source sees them; an `fft`'s rows stay out, as they
    /// stay out of the feed) to `events.log`, a replay's marked `replay` (see
    /// [`event_line`]), one task per source, subscribed
    /// before this returns. The tee ends on the node's shutdown (draining what is
    /// buffered) or when the feed is unregistered; it keeps the feed fed whether or
    /// not a page is open. A lag is recorded once per source in `persist_errors`.
    pub(super) fn tee_events(self: &Arc<Self>, source: &SourceId) {
        let Some(mut rx) = self
            .bus
            .feed_of(source)
            .and_then(|feed| self.bus.subscribe(&feed))
        else {
            return;
        };
        let (source, token) = (source.clone(), self.shutdown.child_token());
        // Weak: a tee never keeps the node alive.
        let inner = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut lagged = false;
            let log = |frame: Frame| {
                if let Some(inner) = inner.upgrade() {
                    let tuning = frame.provenance.job.as_ref().and_then(|job| {
                        inner.jobs.lock().unwrap().get(job).map(|e| e.record.tuning)
                    });
                    inner.log_line(LogFile::Events, &event_line(&frame, tuning));
                }
            };
            loop {
                tokio::select! {
                    biased;
                    _ = token.cancelled() => {
                        // What is still buffered, past any lag, until empty.
                        loop {
                            match rx.try_recv() {
                                Ok(frame) => log(frame),
                                Err(TryRecvError::Lagged(_)) => continue,
                                Err(TryRecvError::Empty | TryRecvError::Closed) => return,
                            }
                        }
                    }
                    r = rx.recv() => match r {
                        Ok(frame) => log(frame),
                        Err(RecvError::Lagged(n)) => {
                            if !std::mem::replace(&mut lagged, true)
                                && let Some(inner) = inner.upgrade()
                            {
                                inner.persist_errors.lock().unwrap().push(format!(
                                    "events.log: source {}: {n} events skipped",
                                    source.0
                                ));
                            }
                        }
                        Err(RecvError::Closed) => return,
                    },
                }
            }
        });
    }

    /// Relaunch every running elastic job on `source` but `except` under the same
    /// id, on the source's current capture: its stages are stopped (the record
    /// stays `Running`, the lease held), then [`Inner::launch`] joins the capture,
    /// sets the record's `tuning` to it, re-expands its graph for it and persists
    /// it, with new stream ids. Called after a tune of the port, never under the
    /// source's gate (the relaunch's own `ensure` takes it). A relaunch that fails
    /// leaves the job `Failed` with the reason; a stop that lands meanwhile wins,
    /// even one that lands while the relaunched launch waits on the gate (see
    /// [`Inner::record_running`]).
    ///
    /// The relaunch runs in its own task, whose handle is returned for the caller
    /// to await: it is cancel-safe, as dropping the op that awaits it (an HTTP
    /// timeout, a client gone) never leaves a job half relaunched with its record
    /// `Running`, its lease held and no supervisor. (A concrete handle, not an
    /// `async fn`, also keeps `launch`'s future type from containing itself.)
    pub(super) fn relaunch_elastic(
        self: &Arc<Self>,
        source: &SourceId,
        except: Option<&JobId>,
    ) -> tokio::task::JoinHandle<()> {
        let (inner, source, except) = (self.clone(), source.clone(), except.cloned());
        tokio::spawn(async move {
            inner.relaunch_elastic_now(&source, except.as_ref()).await;
        })
    }

    /// The body of [`Inner::relaunch_elastic`], in its task.
    async fn relaunch_elastic_now(self: &Arc<Self>, source: &SourceId, except: Option<&JobId>) {
        let Some(port) = self.ports.read().unwrap().get(source).cloned() else {
            return;
        };
        let _one = self.relaunching.lock().await;
        for id in self.leases.elastic_holders(source) {
            if except == Some(&id) || self.shutdown.is_cancelled() {
                continue;
            }
            let (rec, run, done) = {
                let mut jobs = self.jobs.lock().unwrap();
                let Some(e) = jobs.get_mut(&id) else {
                    continue;
                };
                // A launch in progress (recorded, its supervisor not yet set) is left
                // to finish: it joined the capture its lease was granted on.
                if e.record.state != JobState::Running || e.done.is_none() {
                    continue;
                }
                let Some(cancel) = e.cancel.take() else {
                    continue;
                };
                e.relaunch = true;
                cancel.cancel();
                (e.record.clone(), e.run, e.done.take())
            };
            if let Some(h) = done {
                let _ = h.await;
            }
            let running = self
                .jobs
                .lock()
                .unwrap()
                .get(&id)
                .is_some_and(|e| e.record.state == JobState::Running);
            let result = match running {
                true => self.launch(rec).await,
                false => Ok(()),
            };
            if !running || result.is_err() {
                if let Some(e) = self.jobs.lock().unwrap().get_mut(&id) {
                    e.relaunch = false;
                }
                self.leases.release(&id);
                self.leases.idle_if_unheld(port.as_ref()).await;
            }
            if let Err(e) = result {
                self.finish(
                    &id,
                    run,
                    JobState::Failed {
                        reason: e.to_string(),
                    },
                );
            }
        }
    }

    /// Stop every elastic job on `source`, each `Stopped` as by `job_stop`: a scan
    /// is about to time-share the source, and no capture outlasts one of its steps.
    /// A stop that cannot be persisted leaves that job running.
    pub(super) async fn stop_elastic(&self, source: &SourceId) {
        let _one = self.relaunching.lock().await;
        for id in self.leases.elastic_holders(source) {
            let _ = self.stop(&id).await;
        }
    }

    /// Validate `graph` and select a stage for each of its nodes, in graph order.
    fn stages(&self, graph: &Graph) -> Result<Vec<Arc<dyn Stage>>, NodeError> {
        graph::validate(graph, &self.registry)?;
        let mut stages = Vec::with_capacity(graph.nodes.len());
        for n in &graph.nodes {
            let stage = self
                .registry
                .select(&n.kind, &self.backends)
                .ok_or_else(|| GraphError::UnknownStage {
                    node: n.id.clone(),
                    kind: n.kind.clone(),
                    known: self.registry.kinds(),
                })?;
            stages.push(stage);
        }
        Ok(stages)
    }

    /// `graph`, a fresh expansion of a record whose sinks are `sinks`, with them
    /// appended again (see [`JobRecord::sinks`]); a graph the sinks would not validate on
    /// is the error.
    pub(super) fn sinked(&self, graph: Graph, sinks: &[graph::Node]) -> Result<Graph, NodeError> {
        let mut graph = graph;
        graph::append_sinks(&mut graph, sinks, &self.registry)?;
        Ok(graph)
    }

    /// Re-expand `rec`'s graph for the capture `band` when it is of a built-in kind
    /// and was expanded for another rate (`capture_rate_hz`), recording the new rate
    /// and reselecting `stages`. A record without a rate that the node expanded
    /// (written before the field existed) is re-expanded too, and so is one expanded
    /// for this rate that no expansion at it reproduces (an older expansion: a plan
    /// channel recorded before the adjacent-channel guard); an operator's graph
    /// (`operator_graph`, from `graph_put`) is left as stored. The record's `sinks` are
    /// appended to each expansion (a watch's decoder keeps its feed).
    fn fit_capture(
        &self,
        rec: &mut JobRecord,
        band: Tuning,
        stages: &mut Vec<Arc<dyn Stage>>,
    ) -> Result<(), NodeError> {
        let rate = band.bandwidth_hz;
        let Some(kind) = self.expandable_kind(&rec.kind) else {
            return Ok(());
        };
        if rec.operator_graph {
            return Ok(());
        }
        let bin_rate = self.relaunch_bin_rate(&rec.id, rec.tuning, &rec.source, band);
        let modes = &self.modes();
        let opts = rec.start_opts();
        let graph = kind.reexpand(
            &rec.source,
            rec.tuning,
            rate,
            bin_rate,
            &rec.graph,
            opts,
            &rec.options,
            modes,
        );
        // At the same rate the stored graph stands while one of today's expansions (on
        // the bank or the source rate) still gives it, or when none can be made.
        if rec.capture_rate_hz == Some(rate.0) {
            let unbanked = || {
                kind.reexpand(
                    &rec.source,
                    rec.tuning,
                    rate,
                    None,
                    &rec.graph,
                    opts,
                    &rec.options,
                    modes,
                )
            };
            let current = |g: &Result<Graph, _>| {
                g.as_ref().is_ok_and(|g| {
                    self.sinked(g.clone(), &rec.sinks)
                        .is_ok_and(|g| graph::same_pipeline(&g, &rec.graph))
                })
            };
            if graph.is_err() || current(&graph) || current(&unbanked()) {
                return Ok(());
            }
        }
        let graph = self.sinked(graph.map_err(NodeError::Expand)?, &rec.sinks)?;
        *stages = self.stages(&graph)?;
        rec.graph = graph;
        rec.capture_rate_hz = Some(rate.0);
        Ok(())
    }

    /// Point an elastic `rec` at the capture `band` it joined: its `tuning` becomes
    /// the capture and a built-in kind's graph is expanded again for it (whatever
    /// rate it was expanded for), reselecting `stages`; an operator's graph
    /// (`operator_graph`) keeps its graph. Unchanged when it is already there.
    fn follow_capture(
        &self,
        rec: &mut JobRecord,
        band: Tuning,
        stages: &mut Vec<Arc<dyn Stage>>,
    ) -> Result<(), NodeError> {
        if rec.tuning == band {
            return Ok(());
        }
        rec.tuning = band;
        if rec.operator_graph {
            return Ok(());
        }
        let Some(kind) = self.expandable_kind(&rec.kind) else {
            return Ok(());
        };
        let bin_rate = self.bank_bin_rate(&rec.source, band);
        let graph = kind
            .reexpand(
                &rec.source,
                band,
                band.bandwidth_hz,
                bin_rate,
                &rec.graph,
                rec.start_opts(),
                &rec.options,
                &self.modes(),
            )
            .map_err(NodeError::Expand)?;
        let graph = self.sinked(graph, &rec.sinks)?;
        *stages = self.stages(&graph)?;
        rec.graph = graph;
        rec.capture_rate_hz = Some(band.bandwidth_hz.0);
        Ok(())
    }

    /// Mark a leased job `Running`, persist it and enter it in the job table
    /// with `token`; the job's base provenance. On a failed write the lease
    /// is released and nothing is entered. The check, the write and the entry
    /// happen under the jobs lock, so a `job_stop` lands either before (an elastic
    /// relaunch is then refused with `Stopped`, its lease released) or after (it
    /// cancels the new launch). A launch of a job a `replace` stopped meanwhile (a
    /// `graph_put` restart that took its lease before the replace took the gate)
    /// is refused the same way, whatever the kind, and so is a restart's launch of a
    /// job any other stop (a `job_stop`) took during the restart.
    ///
    /// Also the run's generation (see [`JobEntry::run`]) and the sender whose drop
    /// closes the entry's `ended` (see [`JobEntry::ended`]). A launch of a job whose
    /// entry still holds a live run's token (another launch of the id recorded
    /// first: two overlapping `graph_put`s) is refused, its lease left to that run,
    /// which holds the same id's lease; replacing the entry would drop that run's
    /// token uncancelled and leave its stages running.
    pub(super) fn record_running(
        &self,
        mut rec: JobRecord,
        token: &CancellationToken,
    ) -> Result<(Provenance, u64, tokio::sync::watch::Sender<()>), NodeError> {
        rec.state = JobState::Running;
        let mut jobs = self.jobs.lock().unwrap();
        if jobs.get(&rec.id).is_some_and(|e| e.cancel.is_some()) {
            return Err(NodeError::Other(format!(
                "job {} is already running a launch",
                rec.id.0
            )));
        }
        // An elastic job being relaunched, any job a `replace` stopped, or one stopped
        // during a restart (`restart_stopped`), that was stopped (or ended) meanwhile
        // stays so: its stop already returned, so this launch must not undo it.
        if jobs.get(&rec.id).is_some_and(|e| {
            (e.relaunch || e.gated_stop.is_some() || e.restart_stopped)
                && e.record.state != JobState::Running
        }) {
            self.leases.release(&rec.id);
            return Err(NodeError::Stopped(rec.id));
        }
        // The station tally is the job's: the last run's entry holds the newest one, and
        // this run's tally is seeded from the record (see `JobEntry::stations`).
        super::origin::carry_stations(jobs.get(&rec.id).map(|e| &e.record), &mut rec);
        // The hold is the job's too: a relaunch keeps the last entry's (a `set_held`
        // since `rec` was read included) and its flag, which the jobs attached to it read.
        let held = match jobs.get(&rec.id) {
            Some(e) => {
                rec.held = e.record.held.clone();
                e.held.clone()
            }
            None => Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        held.store(rec.held.is_some(), std::sync::atomic::Ordering::SeqCst);
        if let Err(e) = persist(&self.jobs_dir, &rec) {
            self.leases.release(&rec.id);
            return Err(e);
        }
        let t = now();
        let prov = Provenance {
            source: streams_source(&rec),
            job: Some(rec.id.clone()),
            channel: None,
            span: Span {
                start_ns: t,
                end_ns: t,
            },
        };
        let run = self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let (ended, ended_rx) = tokio::sync::watch::channel(());
        jobs.insert(
            rec.id.clone(),
            JobEntry {
                ended_ns: rec.created_ns,
                stations: super::origin::StationTally::seeded(&rec.context),
                record: rec,
                run,
                cancel: Some(token.clone()),
                done: None,
                ended: Some(ended_rx),
                outputs: Vec::new(),
                channel: None,
                blind: false,
                relaunch: false,
                move_mark: false,
                move_failed: None,
                gated_stop: None,
                unidled: false,
                released: false,
                restarting: false,
                restart_stopped: false,
                reaim: None,
                held,
            },
        );
        Ok((prov, run, ended))
    }

    /// Release `id`'s lease after a launch failed past its grant (or a retune put a
    /// lease back after its move failed), unless a live run of the id (another launch
    /// that recorded first, or the retuned job still running) holds it: the lease is
    /// keyed by the id, and that run's supervisor releases it.
    pub(super) fn release_unless_live(&self, id: &JobId) {
        let live = self
            .jobs
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|e| e.cancel.is_some());
        if !live {
            self.leases.release(id);
        }
    }

    /// Record how run `run` of a job ended on its own, unless it was stopped
    /// meanwhile or a later run took the job's entry (see [`JobEntry::run`]).
    /// A failed write keeps the new state in memory and is reported through
    /// `persist_errors`; the job will be resumed on the next `open`. Once the node's
    /// shutdown has begun nothing is recorded: an end then is the shutdown's (a run
    /// cancelled, a source's worker signalled with the node, a relaunch cut short), and the
    /// record stays `Running` so the job resumes.
    pub(super) fn finish(&self, id: &JobId, run: u64, state: JobState) {
        if self.shutdown.is_cancelled() {
            return;
        }
        let mut jobs = self.jobs.lock().unwrap();
        if let Some(entry) = jobs.get_mut(id)
            && entry.run == run
            && entry.record.state == JobState::Running
        {
            // A job on the radio failed of its source's fault: the node has seen the
            // fault, and the episode opens (if it is not open) before this end is
            // stamped, so the heal finds the record inside it.
            if let JobState::Failed { reason } = &state
                && entry.record.input.is_none()
                && reason.starts_with(&format!("source {}: ", entry.record.source.0))
            {
                self.note_fault(&entry.record.source);
            }
            entry.record.state = state;
            entry.ended_ns = now();
            entry.cancel = None;
            if let Err(e) = persist(&self.jobs_dir, &entry.record) {
                self.persist_errors
                    .lock()
                    .unwrap()
                    .push(format!("job {}: {e}", id.0));
            }
            self.prune_history(&mut jobs);
        }
    }
}

impl Inner {
    /// Point the attached record `rec`'s graph at its input job `input` as it runs now.
    /// A rider's graph (a record whose kind's row `rides`, not one the operator put) is
    /// first built again by [`crate::ops::rider_graph`] at the input's band and channel
    /// rate now, so it follows a retune that changed both; it fails, `Other` with the
    /// attach's refusal, when the input's band is now under the row's `min_hz`, the row
    /// is no longer ready or the input gives no packets now (a packet rider, whose job
    /// fails `job <id> runs handler <h>, which gives no packets`); a record of the
    /// attach's (not the operator's graph) that reads an `iq` or `packet` stream but
    /// whose row no longer rides fails too. Then each `stream_in` node is pointed at the input's stream
    /// of the node's own `kind` (`packet`: [`Inner::packet_stream`]; `iq`:
    /// [`Inner::channel_stream`]; else audio, the record's voice `rec.stream` or the main
    /// stream), and each `packet_capture` node gets its `job`, `center_hz`, `mode`,
    /// `access` and `handler` from the input's record and its kind's mode row, so a
    /// relaunch after the input's retune captures under its new centre. `InputNotRunning`,
    /// `NoAudioStream`, `NoVoice`, `NoPacketStream` or `NoChannelStream` when a stream is
    /// not there; for a `packet_capture`, `Other` with the attach's refusal when the
    /// input's row is now restricted or cannot be read ([`crate::ops::capture_row`]).
    fn point_attached(&self, rec: &mut JobRecord, input: &JobId) -> Result<(), NodeError> {
        let modes = self.modes();
        let rider = self
            .expandable_kind(&rec.kind)
            .filter(|_| !rec.operator_graph)
            .and_then(|k| crate::ops::rider_row(&modes, &k));
        if let Some(m) = rider {
            // The input's record as its run has it.
            let of = {
                let jobs = self.jobs.lock().unwrap();
                Self::live_input(&jobs, input)?.record.clone()
            };
            if crate::ops::rides_packets(m) {
                crate::ops::packet_rider_check(m, &modes, &of).map_err(NodeError::Other)?;
                let stream = self.packet_stream(input).map_err(|e| match e {
                    NodeError::NoPacketStream(_, _) => {
                        NodeError::Other(crate::ops::no_packets_refusal(&modes, &of))
                    }
                    e => e,
                })?;
                rec.graph = crate::ops::packet_rider_graph(m, &of, Some(&stream))
                    .map_err(NodeError::Other)?;
            } else {
                let stream = {
                    let jobs = self.jobs.lock().unwrap();
                    Self::live_input(&jobs, input)?.channel.clone()
                };
                rec.graph = crate::ops::rider_graph(m, &modes, &of, stream.as_ref())
                    .map_err(NodeError::Other)?;
            }
        } else if !rec.operator_graph && (reads_iq(&rec.graph) || is_packet_rider(&rec.graph)) {
            // A rider whose row no longer rides (its `rides` dropped, its file removed)
            // fails as one whose row was made broken does.
            let with = match is_packet_rider(&rec.graph) {
                true => "a job's packets",
                false => "a demodulator",
            };
            return Err(NodeError::Other(format!(
                "{kind} cannot ride on job {}: mode {kind} no longer rides with {with}",
                input.0,
                kind = rec.kind
            )));
        }
        let mut pointed = false;
        for n in rec
            .graph
            .nodes
            .iter_mut()
            .filter(|n| n.kind == STREAM_IN_KIND)
        {
            let kind = n
                .params
                .get("kind")
                .and_then(|k| serde_json::from_value(k.clone()).ok());
            let stream = match kind {
                Some(StreamKind::Ts) => self.transport_stream(input)?,
                Some(StreamKind::Packet) => self.packet_stream(input)?,
                Some(StreamKind::Iq) => self.channel_stream(input)?,
                _ => self.audio_stream(input, rec.stream.as_deref())?,
            };
            point_stream_in(n, input, &stream);
            pointed = true;
        }
        if !pointed {
            // No `stream_in` (an operator's graph): the input must still run.
            self.audio_stream(input, rec.stream.as_deref())?;
        }
        if !rec
            .graph
            .nodes
            .iter()
            .any(|n| n.kind == PACKET_CAPTURE_KIND)
        {
            return Ok(());
        }
        let (kind, center_hz, handler) = {
            let jobs = self.jobs.lock().unwrap();
            let e = jobs
                .get(input)
                .ok_or_else(|| NodeError::InputNotRunning(input.clone()))?;
            let r = &e.record;
            (r.kind.clone(), r.tuning.center_hz, r.handler.clone())
        };
        // The attach's row check again: a row edited to restricted, or made unreadable,
        // since the attach ends the capture here (the relaunch fails it with the reason).
        // A kind the registry never had a row for (a `Node::job_start` caller's own name)
        // whose capture recorded no such row is a kind of no row, as at its attach.
        let modes = self.modes();
        let recorded = rec
            .graph
            .nodes
            .iter()
            .filter(|n| n.kind == PACKET_CAPTURE_KIND)
            .any(|n| n.params.get("mode").and_then(|m| m.as_str()) == Some(kind.as_str()));
        let row = match crate::ops::capture_row(&kind, &modes) {
            Ok(row) => row,
            Err(_) if !recorded && self.expandable_kind(&kind).is_none() => None,
            Err(e) => return Err(NodeError::Other(e)),
        };
        let fill = serde_json::json!({
            "job": input.0,
            "center_hz": center_hz.0,
            "mode": row.map(|r| r.id.0.clone()),
            "access": row.and_then(|r| r.access),
        });
        let handler = crate::ops::capture_handler(handler.as_deref(), row);
        for n in rec
            .graph
            .nodes
            .iter_mut()
            .filter(|n| n.kind == PACKET_CAPTURE_KIND)
        {
            if let (Some(p), Some(fill)) = (n.params.as_object_mut(), fill.as_object()) {
                p.extend(fill.clone());
                // The handler the input runs now (one chosen again at its relaunch), named
                // only for a job of a row.
                match &handler {
                    Some(h) => p.insert("handler".into(), h.clone().into()),
                    None => p.remove("handler"),
                };
                match row.and_then(|r| r.content) {
                    Some(c) => p.insert("content".into(), c.word().into()),
                    None => p.remove("content"),
                };
            }
        }
        Ok(())
    }
}

/// Whether `graph` has a `stream_in` node reading an `iq` stream (a rider's).
fn reads_iq(graph: &Graph) -> bool {
    graph.nodes.iter().any(|n| {
        n.kind == STREAM_IN_KIND && n.params.get("kind").and_then(|k| k.as_str()) == Some("iq")
    })
}

/// Whether `graph` runs a `packet_rider` node (a packet rider's; a `packets` capture's
/// graph has none).
fn is_packet_rider(graph: &Graph) -> bool {
    graph
        .nodes
        .iter()
        .any(|n| n.kind == crate::ops::PACKET_RIDER_KIND)
}

/// Point the `stream_in` node `n` of an attached job's graph at `stream` of `input`.
fn point_stream_in(n: &mut graph::Node, input: &JobId, stream: &StreamId) {
    if let Some(p) = n.params.as_object_mut() {
        p.insert("job".into(), input.0.clone().into());
        p.insert("stream".into(), stream.0.clone().into());
    }
}

/// The streams a node's stage outputs to, with their kinds, in the order the stage
/// receives them. Each of `kinds` (the stage's [`outputs_for`](Stage::outputs_for) the
/// node's params), in order, takes the first edge of
/// its kind leaving the node not yet taken, else a job output stream from `fresh`; edges
/// left over (a second edge of one kind) follow. A stage that
/// [emits any kind](StageSpec::emits_any_kind) has one output: the edges leaving it, or
/// one job output stream of its first kind. For a single-output stage both rules give
/// the edges leaving it, or one job output stream when there is none.
fn node_outputs(
    spec: &StageSpec,
    kinds: &[StreamKind],
    mut leaving: Vec<(StreamKind, StreamId)>,
    mut fresh: impl FnMut(usize, StreamKind) -> StreamId,
) -> Vec<(StreamKind, StreamId)> {
    if spec.emits_any_kind() {
        if leaving.is_empty()
            && let Some(&k) = spec.outputs.first()
        {
            leaving.push((k, fresh(0, k)));
        }
        return leaving;
    }
    let mut out = Vec::with_capacity(kinds.len());
    for (at, &k) in kinds.iter().enumerate() {
        match leaving.iter().position(|(ek, _)| *ek == k) {
            Some(i) => out.push(leaving.remove(i)),
            None => out.push((k, fresh(at, k))),
        }
    }
    out.extend(leaving);
    out
}

/// Await a job's stages. The first to end for any reason other than
/// cancellation stops the rest; `Failed` wins over a clean end. Then release
/// the lease, tell the port it is idle if that was its last holder (a job on
/// the radio; an attached job has no port), and unregister the job's streams.
/// All but the streams (this run's own) only while the job's entry is still
/// for `run`: a later run of the id holds the record, the lease and the port.
/// `ended` is dropped once released, before the idle (see [`JobEntry::ended`]).
///
/// With `drain` (a job on no radio and no input job: its stage tasks and their output
/// streams), a stage that ends cleanly stops nothing: its output streams are
/// unregistered, so each consumer sees its input close, flushes and ends in turn, and
/// the rest are cancelled once all have ended or the drain's bound (ms:
/// [`DRAIN_TIMEOUT_MS`], [`REPLAY_DRAIN_TIMEOUT_MS`] for a replay) after the first clean
/// end. A failure still cancels at once.
///
/// `watchers` (the job's proposal watchers, see [`super::propose::watch_for_proposals`])
/// are awaited once the stages have ended and the token is cancelled, at most
/// [`super::propose::PROPOSAL_DRAIN_MS`], so a proposal from the job's last events is
/// noted before its session record is written.
///
/// `tally` (a replay's, see [`Inner::tee_replay`]): its tees are awaited then too, and a
/// replay that did not fail notes in its context what it decoded (see [`replay_note`])
/// before its record is finished.
///
/// `bounded` (the job's graph stage tasks) have [`super::STOP_BOUND`] from the run's
/// cancel (a stop, a failure, a node shutdown) to end. Those still running then are
/// abandoned: their tasks are aborted, which drops each stage with what it holds (a
/// child program is killed with its process group), and never waited for. The run then
/// ends as any run does, below: its lease released, its streams unregistered, its record
/// finished. One stderr line names the job and the abandoned stages' kinds, and a record
/// that ends with the run notes `forced` in its context, both but at a node shutdown
/// (whose own wait, [`super::SHUTDOWN_RUN_END_MS`], is shorter and names the job).
///
/// The supervisor holds the node's awaited shutdown ([`Inner::hold_shutdown`], taken
/// here, before it is spawned) until its run-end work is done, so
/// [`super::Node::shutdown`] waits for that work: all it does but the port's idle, which
/// waits for the source's gate and writes nothing.
pub(super) fn supervise(
    inner: Arc<Inner>,
    id: JobId,
    run: (u64, tokio::sync::watch::Sender<()>),
    port: Option<Arc<dyn Port>>,
    set: JoinSet<Result<(), StageError>>,
    token: CancellationToken,
    ending: Ending,
) -> impl std::future::Future<Output = ()> + Send + 'static {
    let hold = inner.hold_shutdown(&id);
    supervise_run(inner, id, run, port, set, token, ending, hold)
}

/// The body of [`supervise`]; `hold` is let go before the port's idle.
#[allow(clippy::too_many_arguments)]
async fn supervise_run(
    inner: Arc<Inner>,
    id: JobId,
    (run, ended): (u64, tokio::sync::watch::Sender<()>),
    port: Option<Arc<dyn Port>>,
    mut set: JoinSet<Result<(), StageError>>,
    token: CancellationToken,
    Ending {
        streams,
        drain,
        watchers,
        tally,
        mut bounded,
        downstream,
    }: Ending,
    hold: super::ShutdownHold,
) {
    let (mut drain, drain_ms) = match drain {
        Some((d, ms)) => (Some(d), ms),
        None => (None, DRAIN_TIMEOUT_MS),
    };
    let mut failure = None;
    // Whether a stage ended the job (not a stop, nothing failing).
    let mut stage_ended = false;
    // When a draining job's first clean end gave the rest `drain_ms`.
    let mut deadline: Option<tokio::time::Instant> = None;
    // The stop's bound: when the run's cancel gave the bounded stages still running
    // `stop_bound` to end, whether it has passed, the stage tasks abandoned at it (left
    // in `set`, never joined) and whether there were any.
    let stop_bound = inner.stop_bound();
    let mut stop_at: Option<tokio::time::Instant> = None;
    let mut bound_passed = false;
    let mut abandoned: HashSet<tokio::task::Id> = HashSet::new();
    let mut forced = false;
    loop {
        if stop_at.is_none() && token.is_cancelled() && !bounded.is_empty() {
            stop_at = Some(tokio::time::Instant::now() + stop_bound);
        }
        // All that is left was abandoned.
        if !abandoned.is_empty() && set.len() == abandoned.len() {
            break;
        }
        let draining = deadline.filter(|_| !token.is_cancelled());
        let bound = stop_at.filter(|_| !bound_passed);
        let now = tokio::time::Instant::now();
        let next = tokio::select! {
            biased;
            next = set.join_next_with_id() => next,
            // The drain's bound passed: the rest are cancelled.
            _ = tokio::time::sleep_until(draining.unwrap_or(now)), if draining.is_some() => {
                token.cancel();
                continue;
            }
            // The run's cancel starts the stop's bound (above).
            _ = token.cancelled(), if stop_at.is_none() && !bounded.is_empty() => continue,
            _ = tokio::time::sleep_until(bound.unwrap_or(now)), if bound.is_some() => {
                bound_passed = true;
                if !bounded.is_empty() {
                    let mut kinds = Vec::new();
                    for (task, (kind, handle)) in bounded.drain() {
                        handle.abort();
                        abandoned.insert(task);
                        kinds.push(kind);
                    }
                    kinds.sort();
                    if !inner.shutdown.is_cancelled() {
                        eprintln!(
                            "zeta: job {}: abandoned {} after its cancel, its stages still running: {}",
                            id.0,
                            seconds(stop_bound),
                            kinds.join(", ")
                        );
                    }
                    forced = true;
                }
                continue;
            }
        };
        let Some(r) = next else { break };
        let task = match &r {
            Ok((task, _)) => *task,
            Err(e) => e.id(),
        };
        let ended_kind = bounded.remove(&task).map(|(kind, _)| kind);
        // An abandoned stage's end (its abort, as a rule) is no part of the run's.
        if abandoned.remove(&task) {
            continue;
        }
        match r {
            Ok((_, Err(StageError::Cancelled))) => {}
            Ok((task, Ok(()))) => {
                stage_ended |= !token.is_cancelled();
                // A program stage's own end needs no drain when nothing reads what it
                // wrote: the ask its row declares waits for an upstream stage's end,
                // not for this one. With a downstream edge the program's output
                // closes instead and the consumer reads what it wrote before its exit
                // (a replay's transport stream into `av_decode`, its last frames): the
                // job's end there cuts the consumer off mid-buffer.
                let program_ended =
                    ended_kind.as_deref() == Some("external_decode") && !downstream.contains(&task);
                match drain
                    .as_mut()
                    .filter(|_| !token.is_cancelled() && !program_ended)
                {
                    // Its consumers see their input close, flush and end in turn.
                    Some(outputs) => {
                        for s in outputs.remove(&task).unwrap_or_default() {
                            inner.bus.unregister(&s);
                        }
                        deadline.get_or_insert_with(|| {
                            tokio::time::Instant::now() + Duration::from_millis(drain_ms)
                        });
                    }
                    None => token.cancel(),
                }
            }
            Ok((_, Err(StageError::Failed(m)))) => {
                failure.get_or_insert(m);
                token.cancel();
            }
            Err(e) => {
                failure.get_or_insert(format!("stage task: {e}"));
                token.cancel();
            }
        }
    }
    if drain.is_some() {
        token.cancel();
    }
    // Every stage has ended: the watchers drain what is buffered on the cancelled token,
    // then end, before the session record below reads the job's context.
    if !watchers.is_empty() {
        token.cancel();
        super::propose::drain_watchers(watchers).await;
    }
    // A replay's count tees take what is buffered on the cancelled token, then end.
    let events = match tally {
        Some(tally) => {
            token.cancel();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
            for tee in tally.tees {
                let _ = tokio::time::timeout_at(deadline, tee).await;
            }
            Some(tally.events.load(Ordering::Relaxed))
        }
        None => None,
    };
    // An elastic job being relaunched keeps its record `Running` and its lease
    // for the relaunch (see `Inner::relaunch_elastic`). A run whose entry a later
    // run took leaves the record, the lease and the port to that run. A holder marked for a
    // capture move whose run failed, but for its source's fault, is kept the same way for
    // the move to relaunch, its reason noted (see `JobEntry::move_mark`).
    let (ours, relaunch) = inner
        .jobs
        .lock()
        .unwrap()
        .get_mut(&id)
        .map_or((true, false), |e| {
            let fault = format!("source {}: ", e.record.source.0);
            // Not a job stopped meanwhile (a stage that fails at its cancel): its stop
            // stands, and its lease goes now.
            let held = e.run == run
                && e.move_mark
                && !e.relaunch
                && e.record.state == JobState::Running
                && failure.as_ref().is_some_and(|f| !f.starts_with(&fault));
            if held {
                e.move_failed = failure.clone();
            }
            (e.run == run, e.relaunch || held)
        });
    let keep = relaunch || !ours;
    // After node shutdown the record must stay `Running` so the job resumes.
    if !inner.shutdown.is_cancelled() && !keep {
        // A record that ends with a run whose stages were abandoned says so.
        if forced {
            let note = format!("a stage did not end within {}", seconds(stop_bound));
            let _ = inner.context_merge(&id, serde_json::json!({ "forced": note }));
        }
        let capture = inner
            .jobs
            .lock()
            .unwrap()
            .get(&id)
            .map(|e| e.record.clone())
            .filter(|r| r.kind == JobKind::Capture.name());
        if let Some(rec) = capture {
            super::capture::capture_finished(&inner, &rec, failure.as_deref(), stage_ended).await;
        }
        // The exploration job's session record, its context as the end left it.
        let ending = inner
            .jobs
            .lock()
            .unwrap()
            .get(&id)
            .map(|e| e.record.clone());
        if let Some(rec) = ending {
            super::propose::record_session(&inner, &rec);
        }
        // A replay that did not fail (it ended, or was stopped) says what it decoded,
        // written before the record is finished so the terminal record holds it.
        if let (None, Some(events)) = (&failure, events) {
            let context = inner
                .jobs
                .lock()
                .unwrap()
                .get(&id)
                .map(|e| e.record.context.clone());
            if let Some(patch) = context.map(|c| replay_note(&c, events)) {
                let _ = inner.context_merge(&id, patch);
            }
        }
        let end = match failure {
            Some(reason) => JobState::Failed { reason },
            None => match inner.input_lost_to_fault(&id) {
                Some(input) => JobState::Failed {
                    reason: NodeError::InputNotRunning(input).to_string(),
                },
                None => JobState::Stopped,
            },
        };
        inner.finish(&id, run, end);
    }
    // The station tally's end-of-run flush (design 4.2), whatever the end (a stop, a
    // relaunch, a node shutdown): the rules tees ended on the token before the run's last
    // frames, and the next run seeds from what this writes. Before the streams go, so a
    // kept answer's republish still reaches the job's event output; a no-op for a clean
    // tally or a run a later one replaced.
    let source = inner
        .jobs
        .lock()
        .unwrap()
        .get(&id)
        .map(|e| e.record.source.clone());
    if let Some(source) = source {
        inner.write_stations(&id, run, &source);
    }
    // The only place a started job's lease is released, but for a relaunch that
    // fails (`Inner::relaunch_elastic`).
    if port.is_some() && !keep {
        inner.leases.release(&id);
    }
    for s in &streams {
        inner.bus.unregister(s);
    }
    // Read under the lock a gated stop sets it under (`Inner::stop_gated`): that
    // stop holds the source's gate, so the idle (which takes it) is left out. So is
    // it after a stop whose caller idles the port itself (`Inner::stop_unidled`).
    let unidled = {
        let mut jobs = inner.jobs.lock().unwrap();
        match jobs.get_mut(&id) {
            Some(e) if e.run == run => {
                // A relaunch keeps the lease; nothing was released.
                e.released = !relaunch;
                let unidled = e.gated_stop.is_some() || e.unidled;
                // An owned or transient record that ended goes now (see `Inner::prune_history`).
                if e.record.owner.is_some() || e.record.transient {
                    inner.prune_history(&mut jobs);
                }
                unidled
            }
            _ => false,
        }
    };
    drop(ended);
    // The run-end work is done: a shutdown does not wait for the idle, which may wait for
    // a gate held at the signal.
    drop(hold);
    if let Some(port) = port
        && !keep
        && !unidled
    {
        inner.leases.idle_if_unheld(port.as_ref()).await;
    }
}

/// `d` in seconds, as the stop's note and line give it: `5 s`, `1.5 s`.
fn seconds(d: Duration) -> String {
    format!("{} s", d.as_secs_f64())
}

/// The context patch a replay ends with, from its `context` and the `events` it decoded:
/// its `replay` object (`capture`, `captures`, `source`, `start_ns`, `end_ns`) with
/// `events` added, and `note: "replayed <n> capture(s) from <source>: <events> event(s)"`.
fn replay_note(context: &serde_json::Value, events: u64) -> serde_json::Value {
    let mut replay = context
        .get("replay")
        .and_then(|r| r.as_object())
        .cloned()
        .unwrap_or_default();
    let n = replay
        .get("captures")
        .and_then(|c| c.as_array())
        .map_or(0, Vec::len);
    let source = replay
        .get("source")
        .and_then(|s| s.as_str())
        .unwrap_or_default()
        .to_string();
    replay.insert("events".into(), events.into());
    serde_json::json!({
        "replay": replay,
        "note": format!("replayed {n} capture(s) from {source}: {events} event(s)"),
    })
}

impl Inner {
    /// The input job of the attached job `id` when that input died of its source's
    /// fault: its record is `Failed` with a `source <id>: ` reason and its source's port
    /// still reports a fault. Such an attached job ends `Failed` as `InputNotRunning`
    /// rather than `Stopped` (its `stream_in` ended cleanly on the closed stream), the
    /// reason a resume relaunches once the input runs again, so the node's recovery of
    /// the source brings it back with its input. `None` for a job on the radio and for
    /// any other end of the input (stopped, restarted, failed for another reason).
    fn input_lost_to_fault(&self, id: &JobId) -> Option<JobId> {
        let jobs = self.jobs.lock().unwrap();
        let input = jobs.get(id)?.record.input.clone()?;
        let rec = &jobs.get(&input)?.record;
        let JobState::Failed { reason } = &rec.state else {
            return None;
        };
        if !reason.starts_with("source ") {
            return None;
        }
        let source = rec.source.clone();
        drop(jobs);
        let port = self.ports.read().unwrap().get(&source).cloned()?;
        port.fault().is_some().then_some(input)
    }
}

/// Republish a port's blocks as `Payload::Iq` frames on a job's IQ stream,
/// as one of the job's supervised tasks. A port fault (checked on every block
/// and every 200 ms) fails the job. A port that closes without a fault closes
/// the IQ stream so the stages drain and end the job; the forwarder itself
/// then waits for cancellation, so it never ends a job on its own.
async fn forward_iq(
    bus: Arc<StreamBus>,
    prov: Provenance,
    stream: StreamId,
    port: Arc<dyn Port>,
    mut rx: IqReceiver,
    cancel: CancellationToken,
) -> Result<(), StageError> {
    let faulted = |f: String| StageError::Failed(source_fault_reason(port.id(), &f));
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let block = tokio::select! {
            _ = cancel.cancelled() => return Err(StageError::Cancelled),
            _ = tick.tick() => {
                if let Some(f) = port.fault() {
                    return Err(faulted(f));
                }
                continue;
            }
            r = rx.recv() => match r {
                Ok(b) => b,
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => {
                    if let Some(f) = port.fault() {
                        return Err(faulted(f));
                    }
                    bus.unregister(&stream);
                    cancel.cancelled().await;
                    return Err(StageError::Cancelled);
                }
            },
        };
        if let Some(f) = port.fault() {
            return Err(faulted(f));
        }
        let rate = block.sample_rate_hz.0.max(1) as u128;
        let end = block.t0.0 + (block.samples.len() as u128 * 1_000_000_000 / rate) as u64;
        let provenance = Provenance {
            span: Span {
                start_ns: block.t0,
                end_ns: Timestamp(end),
            },
            ..prov.clone()
        };
        bus.publish(Frame::new(stream.clone(), provenance, Payload::Iq(block)));
    }
}

/// Push a port's blocks into its ring, creating the ring on the first block
/// and sizing it to the memory budget at the new rate when the rate changes
/// (a retune; the ring restarts, so the old rate's samples are not trimmed).
/// Each push bumps the source's ring tick ([`Inner::ring_tick`]) once the ring
/// is unlocked. A node with no ring budget ([`ring_seconds_for`]) makes no ring
/// and pushes nothing: it logs once per rate that the ring is disabled.
pub(super) async fn feed_ring(inner: Arc<Inner>, source: SourceId, mut rx: IqReceiver) {
    let mut logged: HashSet<u64> = HashSet::new();
    let tick = inner.ring_tick_tx(&source);
    loop {
        let block = tokio::select! {
            _ = inner.shutdown.cancelled() => return,
            r = rx.recv() => match r {
                Ok(b) => b,
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return,
            },
        };
        let rate = block.sample_rate_hz.0;
        let seconds = ring_seconds_for(inner.ring_budget_bytes, rate, inner.ring_seconds);
        if logged.insert(rate) {
            match seconds > 0.0 {
                true => eprintln!(
                    "zeta: ring for {}: {seconds:.2} s at {rate} Hz ({:.1} MB)",
                    source.0,
                    seconds * rate as f64 * 8.0 / 1e6
                ),
                // No ring is made at all: the node keeps no IQ (a pcap check's scratch
                // node, whose replayer never reads a sample back).
                false => eprintln!("zeta: ring for {}: disabled (no IQ retained)", source.0),
            }
        }
        if seconds <= 0.0 {
            continue;
        }
        let ring = inner
            .rings
            .lock()
            .unwrap()
            .entry(source.clone())
            .or_insert_with(|| Arc::new(RwLock::new(IqRing::new(seconds, block.sample_rate_hz))))
            .clone();
        {
            let mut ring = ring.write().unwrap();
            if ring.sample_rate_hz() != block.sample_rate_hz {
                // `push` restarts the ring at the new rate with this length.
                ring.set_capacity_seconds(seconds);
            }
            ring.push(&block);
        }
        tick.send_modify(|n| *n = n.wrapping_add(1));
    }
}

/// Forward a port's blocks to its channel bank, which does its filtering
/// elsewhere ([`ChannelBank::push`] never blocks). The first block of a new
/// capture band (rate or centre) replaces the bank with one for that band. A
/// lag (blocks lost before the bank) resets the bank.
///
/// [`ChannelBank::push`]: crate::bank::ChannelBank::push
pub(super) async fn feed_bank(inner: Arc<Inner>, source: SourceId, mut rx: IqReceiver) {
    loop {
        let block = tokio::select! {
            _ = inner.shutdown.cancelled() => return,
            r = rx.recv() => match r {
                Ok(b) => b,
                Err(RecvError::Lagged(_)) => {
                    let bank = inner
                        .banks
                        .lock()
                        .unwrap()
                        .get(&source)
                        .and_then(|s| s.bank.clone());
                    if let Some(bank) = bank {
                        bank.reset();
                    }
                    continue;
                }
                Err(RecvError::Closed) => return,
            },
        };
        let band = Tuning {
            center_hz: block.center_hz,
            bandwidth_hz: block.sample_rate_hz,
        };
        if let Some(bank) = inner.feed_sync_bank(&source, band) {
            bank.push(&block);
        }
    }
}

/// Counts a running transcript tee in `Inner::tees` while it lives.
struct TeeRunning(Arc<std::sync::atomic::AtomicUsize>);

impl TeeRunning {
    fn new(count: Arc<std::sync::atomic::AtomicUsize>) -> Self {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(count)
    }
}

impl Drop for TeeRunning {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Counts a running task of a job's stage set in `Inner::stages` while it lives:
/// made before the task is spawned and moved into it, so the count drops however
/// the task ends, an abort included.
pub(super) struct StageRunning(Arc<std::sync::atomic::AtomicUsize>);

impl StageRunning {
    pub(super) fn new(count: Arc<std::sync::atomic::AtomicUsize>) -> Self {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(count)
    }
}

impl Drop for StageRunning {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The `transcripts.log` line for `frame` (`None` unless it is a `transcript`
/// event): `job`'s fields, the frame's span, and the event's `text`,
/// `language`, `dropped` and `error` (`null`/`false` when absent).
fn transcript_line(job: &serde_json::Value, frame: &Frame) -> Option<serde_json::Value> {
    let Payload::Event(v) = &frame.payload else {
        return None;
    };
    if v["protocol"] != "transcript" {
        return None;
    }
    let text = |k: &str| v.get(k).filter(|x| x.is_string()).cloned();
    let mut line = job.clone();
    let m = line.as_object_mut()?;
    m.insert("t_ns".into(), now().0.into());
    m.insert("start_ns".into(), frame.provenance.span.start_ns.0.into());
    m.insert("end_ns".into(), frame.provenance.span.end_ns.0.into());
    m.insert("text".into(), text("text").into());
    m.insert("language".into(), text("language").into());
    m.insert("dropped".into(), (v["dropped"] == true).into());
    m.insert("error".into(), text("error").into());
    Some(line)
}

/// The `events.log` line for `frame`: `t_ns`, the frame's provenance (`source`,
/// `job`, `channel`, `start_ns`, `end_ns`), the job's `center_hz` and
/// `bandwidth_hz` (`tuning`; `null` for a job no longer listed) and the event
/// itself as `event` (`null` for a frame that is not an event).
///
/// A replay's frame (its source is [`super::REPLAY_SOURCE`]) is marked `replay: true`,
/// and its `t_ns` is the recording's: the event's own `t_ns`, else the end of the frame's
/// span, so the line says when the event was on the air, not when it was decoded. A live
/// line has no `replay` key.
fn event_line(frame: &Frame, tuning: Option<Tuning>) -> serde_json::Value {
    let prov = &frame.provenance;
    let event = match &frame.payload {
        Payload::Event(v) => v.clone(),
        _ => serde_json::Value::Null,
    };
    let replay = prov.source.0 == super::REPLAY_SOURCE;
    let t_ns = match replay {
        true => event["t_ns"].as_u64().unwrap_or(prov.span.end_ns.0),
        false => now().0,
    };
    let mut line = serde_json::json!({
        "t_ns": t_ns,
        "source": prov.source.0,
        "job": prov.job.as_ref().map(|j| j.0.clone()),
        "channel": prov.channel.as_ref().map(|c| c.0.clone()),
        "center_hz": tuning.map(|t| t.center_hz.0),
        "bandwidth_hz": tuning.map(|t| t.bandwidth_hz.0),
        "start_ns": prov.span.start_ns.0,
        "end_ns": prov.span.end_ns.0,
        "event": event,
    });
    if replay {
        line["replay"] = true.into();
    }
    line
}

/// Register a job stream; the rows of an `fft` stage are spectrum data, not events a
/// source's feed should carry, so they stay out of it.
fn register_event_stream(
    bus: &crate::stream::StreamBus,
    from_kind: &str,
    kind: StreamKind,
    role: Option<&str>,
    prov: Provenance,
) -> StreamId {
    if from_kind == "fft" {
        bus.register_unfed(kind, prov)
    } else {
        bus.register_with_role(kind, prov, role)
    }
}

/// `outputs` as the (kind, stream) pairs the event tees and the proposal watcher take.
fn pairs(outputs: &[JobOutput]) -> Vec<(StreamKind, StreamId)> {
    outputs.iter().map(|o| (o.kind, o.id.clone())).collect()
}

/// The source a job's streams name: [`super::REPLAY_SOURCE`] for a replay
/// (`capture_decode`), whose events then reach only the `replay` feed; the record's own
/// source for every other job.
fn streams_source(rec: &JobRecord) -> SourceId {
    match rec.replay {
        Some(_) => SourceId(super::REPLAY_SOURCE.into()),
        None => rec.source.clone(),
    }
}
