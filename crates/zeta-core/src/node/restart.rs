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
        if let Some(owner) = &rec.owner {
            return Err(NodeError::Other(format!(
                "job {} was started by job {}: it is that job's to start again; start a new one",
                id.0, owner.0
            )));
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
        if !on_radio {
            self.inner.rehandle(&mut rec)?;
            return self.inner.launch(rec).await;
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
        let checked = (|| {
            self.inner.rehandle(&mut rec)?;
            if !rec.elastic
                && let Some(kind) = self.inner.expandable_kind(&rec.kind)
                && let Some(job) = self
                    .duplicate_of(
                        &rec.source,
                        &rec.kind,
                        rec.tuning,
                        kind.start_params(&rec.graph),
                        rec.handler.as_deref(),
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
        let (started, after) = match checked {
            Err(e) => (Err(e), AfterGate::Nothing),
            Ok(()) if scan => {
                self.inner
                    .launch_replacing(rec, guard.as_ref(), replace)
                    .await
            }
            Ok(()) => match guard.as_ref() {
                Some(g) if !replace.is_empty() => {
                    match self.replace_holders(&rec.source, replace, g).await {
                        Ok(()) => self.inner.launch_gated(rec, Some(g)).await,
                        Err(e) => (Err(e), AfterGate::Nothing),
                    }
                }
                g => self.inner.launch_gated(rec, g).await,
            },
        };
        drop(guard);
        self.inner.after_gate(after).await;
        if started.is_err() && !replace.is_empty() {
            self.idle_if_unheld(port.as_ref()).await;
        }
        started
    }
}
