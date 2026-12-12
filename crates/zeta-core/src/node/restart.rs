//! `job_restart`: a stopped or failed job run again under its id. Its kept record is
//! launched as a resume launches it ([`Inner::launch_gated`]): its handler settled again
//! ([`Inner::rehandle`]), its graph expanded again for the capture it gets, its lease
//! taken under the source's gate (the `replace` holders stopped first), so the job keeps
//! its id, its colour on the page, its transcripts and its Send to group.

use super::launch::AfterGate;
use super::{Node, NodeError};
use crate::job::JobState;
use crate::ops::JobKind;
use crate::types::JobId;

impl Node {
    /// Run the ended job `id` (`Stopped` or `Failed`) again under its id, from its kept
    /// record. Refused: an unknown id (`UnknownJob`), a job still running (`job <id> is
    /// running`), a `packets` capture, a `choose`, a replay and a transient job (each
    /// starts afresh, never under an old id), and a `replace` on a job that holds no
    /// radio. A job on a radio is launched under the source's gate: the `replace`
    /// holders stopped first ([`Node::replace_holders`]; for a scan, only when it steps,
    /// as on `job_start`), then an identical rigid job already running is a `Duplicate`
    /// naming it, then the lease (a `conflict` names the holders). An attached job is
    /// launched on its input's current streams (`InputNotRunning` while the input is
    /// not running). A launch that fails records nothing: the job stays as it ended.
    ///
    /// Under the gate of the job's source (an attached job's too, held over its launch),
    /// the job's `owner` is read again and a watch that lists it applies its `on_restart`
    /// ([`Inner::restart_policy`]); a release takes it off the list once the launch runs.
    /// The run that ended leaves nothing on the new one: `stopped_after`, `forced`, `input`
    /// (a handler's lost input), an old `kept_by` and a failed watch's bound's
    /// `note: "watch <id> failed"` are cleared from its context.
    pub async fn job_restart(&self, id: &JobId, replace: &[JobId]) -> Result<(), NodeError> {
        // Under the job's restart lock, as a retune or a `graph_put` restart: one at a time.
        let _restart = self
            .inner
            .restart_guard(id)
            .await
            .ok_or_else(|| NodeError::UnknownJob(id.clone()))?;
        let (rec, ended) = {
            let jobs = self.inner.jobs.lock().unwrap();
            let e = jobs
                .get(id)
                .ok_or_else(|| NodeError::UnknownJob(id.clone()))?;
            if e.cancel.is_some() || e.record.state == JobState::Running {
                return Err(NodeError::Other(format!("job {} is running", id.0)));
            }
            (e.record.clone(), e.ended.clone())
        };
        let refused = |why: &str| Err(NodeError::Other(format!("job {}: {why}", id.0)));
        // Read again under the gate, with the watch's policy (`Inner::restart_policy`).
        if let Some(owner) = &rec.owner {
            return Err(owned(id, owner));
        }
        if rec.kind == JobKind::Packets.name() {
            return refused("packet capture does not resume: attach again");
        }
        if rec.kind == JobKind::Choose.name() || rec.transient {
            return refused("a choose is not restarted: start a new one");
        }
        if rec.replay.is_some() {
            return refused("a replay is not restarted: decode the capture again");
        }
        let on_radio = rec.input.is_none() && !rec.leaseless();
        if !on_radio && !replace.is_empty() {
            return refused("it holds no radio, so replace has nothing to make room for");
        }
        // The last run has released and unregistered (closed already once it has), so a
        // supervisor still idling the port is not raced.
        if let Some(mut ended) = ended {
            let _ = ended.changed().await;
        }
        // The flags that end a relaunch of a stopped job (see `Inner::record_running`)
        // belong to the last run: this is a new one.
        if let Some(e) = self.inner.jobs.lock().unwrap().get_mut(id)
            && e.cancel.is_none()
        {
            e.relaunch = false;
            e.gated_stop = None;
            e.restart_stopped = false;
        }
        let mut rec = rec;
        // What the last run left on the record describes that run, and a `kept_by` the
        // watch that kept it then: this is a new one (a watch's `on_restart` notes it
        // again below).
        if !rec.context.is_object() {
            rec.context = serde_json::json!({});
        }
        if let Some(c) = rec.context.as_object_mut() {
            for key in ["stopped_after", "forced", "input", "kept_by"] {
                c.remove(key);
            }
            // The note a failed watch's bound leaves on a decoder it stopped; any other
            // note is the operator's or another mechanism's, and stays.
            if c.get("note")
                .and_then(|n| n.as_str())
                .is_some_and(is_bound_note)
            {
                c.remove("note");
            }
        }
        if !on_radio {
            // A job attached to a decoder a watch lists: the policy under its source's
            // gate, held over the launch, which takes no gate (an attached job never
            // touches the radio).
            let _gate = match self.port(&rec.source) {
                Some(_) => Some(self.gate_guard(&rec.source).await),
                None => None,
            };
            let released = self.inner.restart_policy(&mut rec)?;
            self.inner.rehandle(&mut rec)?;
            let started = self.inner.launch(rec).await;
            if let (Ok(()), Some(r)) = (&started, &released) {
                self.inner.unlist(r);
            }
            return started;
        }
        let port = self
            .port(&rec.source)
            .ok_or_else(|| NodeError::UnknownSource(rec.source.clone()))?;
        let scan = rec.kind == JobKind::Scan.name();
        // A scan takes the gate only with a `replace`, as on `job_start`: one that waits
        // for a held source does so after its launch, not under the gate.
        let guard = match scan {
            true => self.gate_for_replace(&rec.source, replace).await,
            false => Some(self.gate_guard(&rec.source).await),
        };
        // A scan without one takes the gate for the policy alone (a watch lists no scan).
        let policy_gate = match guard {
            Some(_) => None,
            None => Some(self.gate_guard(&rec.source).await),
        };
        let mut released = None;
        let checked = (|| {
            released = self.inner.restart_policy(&mut rec)?;
            self.inner.rehandle(&mut rec)?;
            if !rec.elastic
                && let Some(kind) = self.inner.expandable_kind(&rec.kind)
                && let Some(job) = self
                    .duplicate_of(
                        &rec.source,
                        &rec.kind,
                        rec.tuning,
                        // What the relaunch will run, not what the stored graph last
                        // ran: a re-choice to another handler takes that handler's
                        // params, so the job it lands beside is the duplicate.
                        crate::ops::relaunch_start_params(
                            &kind,
                            rec.handler.as_deref(),
                            &rec.graph,
                            &self.inner.modes(),
                        ),
                        rec.handler.as_deref(),
                        &rec.options,
                    )
                    .filter(|j| !replace.contains(j))
            {
                let t = rec.tuning;
                return Err(NodeError::Duplicate {
                    message: format!(
                        "an identical {} already runs on {} at {}/{} Hz as job {}",
                        rec.kind, rec.source.0, t.center_hz.0, t.bandwidth_hz.0, job.0
                    ),
                    job,
                });
            }
            if let Some(g) = guard.as_ref() {
                self.check_replace(&rec.source, replace, g)?;
            }
            Ok(())
        })();
        drop(policy_gate);
        let (started, after) = match checked {
            Err(e) => (Err(e), AfterGate::Nothing),
            Ok(()) if scan => {
                self.inner
                    .launch_replacing(rec, guard.as_ref(), replace, None)
                    .await
            }
            Ok(()) => match guard.as_ref() {
                Some(g) if !replace.is_empty() => {
                    match self.replace_holders(&rec.source, replace, g).await {
                        Ok(()) => self.inner.launch_gated(rec, Some(g), None).await,
                        Err(e) => (Err(e), AfterGate::Nothing),
                    }
                }
                g => self.inner.launch_gated(rec, g, None).await,
            },
        };
        // Off the watch's list once the launch ran, still under the gate: a launch that
        // fails records nothing, and the job stays as it ended, listed.
        if let (Ok(()), Some(r)) = (&started, &released) {
            self.inner.unlist(r);
        }
        drop(guard);
        self.inner.after_gate(after).await;
        if started.is_err() && !replace.is_empty() {
            self.idle_if_unheld(port.as_ref()).await;
        }
        started
    }
}

/// The refusal of a restart of `id`, a job the controller `owner` started.
pub(super) fn owned(id: &JobId, owner: &JobId) -> NodeError {
    NodeError::Other(format!(
        "job {} was started by job {}: it is that job's to start again; start a new one",
        id.0, owner.0
    ))
}

/// Whether `note` is the one a failed watch's bound leaves on a decoder it stopped:
/// `watch <id> failed`, the id one word.
fn is_bound_note(note: &str) -> bool {
    note.strip_prefix("watch ")
        .and_then(|n| n.strip_suffix(" failed"))
        .is_some_and(|id| !id.is_empty() && !id.contains(char::is_whitespace))
}
