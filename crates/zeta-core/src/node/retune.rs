//! `job_retune`: a running job on the radio moved to a new band under the same id. Its
//! lease moves under the source's gate ([`crate::lease::LeaseManager::retune_locked`]),
//! its graph is expanded again for the new band, and its run is replaced by one on that
//! graph ([`Inner::relaunch_in_place`]) without the record leaving `Running` or the
//! lease being let go in between.

use std::sync::Arc;

use tokio::sync::OwnedMutexGuard;
use tokio_util::sync::CancellationToken;

use super::launch::AfterGate;
use super::{Inner, Node, NodeError};
use crate::job::{JobRecord, JobState};
use crate::lease::LeaseError;
use crate::ops::{JobKind, RETUNE_CARRIED_PARAMS};
use crate::port::{Port, PortError, Tuning};
use crate::types::{JobId, SourceId};

impl Node {
    /// Move the running job `id` (of the expandable `kind`) to `want` under its id.
    /// Under one hold of its source's gate: the `replace` jobs are stopped (see
    /// [`Node::replace_holders`]), the job's lease is moved to `want` (inside the
    /// capture untuned, outside it a tune when nobody else holds the source, else a
    /// conflict that puts the old lease back and changes nothing), its graph is
    /// expanded again for `want` at the capture's rate and the job relaunched on it
    /// ([`Inner::relaunch_in_place`]). A graph that cannot be expanded for `want` puts
    /// the old band's lease back (best effort) and is `Expand`, the job left running as
    /// it was. Once the gate is let go, a tune relaunches the elastic jobs on the new
    /// capture. Once the lease move has returned, the rest runs on the node's own task
    /// ([`Inner::on_move_task`]), so a caller dropped then leaves nothing held.
    ///
    /// A job of a Send to group with another member running is moved with the whole
    /// group ([`Node::group_retune`]).
    ///
    /// `Other("job <id> is not running in this node ...")` for a job that does not
    /// run here (a one-shot node runs only what it started).
    pub async fn job_retune(
        &self,
        id: &JobId,
        kind: &JobKind,
        want: Tuning,
        replace: &[JobId],
    ) -> Result<(), NodeError> {
        if let Some((group, source)) = self.inner.retuned_group(id) {
            return self.group_retune(id, &group, &source, want, replace).await;
        }
        // The restart and its attached jobs' relaunch under the job's restart lock,
        // taken before the gate: another restart of it waits its turn.
        let restart = self.inner.restart_guard(id).await;
        let mut rec = {
            let jobs = self.inner.jobs.lock().unwrap();
            let e = jobs
                .get(id)
                .ok_or_else(|| NodeError::UnknownJob(id.clone()))?;
            if e.cancel.is_none() || e.record.state != JobState::Running {
                return Err(NodeError::Other(format!(
                    "job {} is not running in this node (one-shot: use --node against zeta serve)",
                    id.0
                )));
            }
            e.record.clone()
        };
        let port = self
            .port(&rec.source)
            .ok_or_else(|| NodeError::UnknownSource(rec.source.clone()))?;
        let guard = self.inner.leases.gate_guard(&rec.source).await;
        // The handler the relaunch runs, decided as a restart decides it, before anything
        // is stopped or moved: a named one no longer ready refuses the retune (the job
        // runs on as it was), a chosen one is chosen again and the graph below is its.
        self.inner.rehandle(&mut rec)?;
        if !replace.is_empty() {
            self.replace_holders(&rec.source, replace, &guard).await?;
        }
        // Marked before the tune: a bank-path run fails at the new band's first block.
        let marks = self
            .inner
            .mark_for_move(&rec.source, std::slice::from_ref(id));
        let moved = self
            .inner
            .leases
            .retune_locked(port.as_ref(), id, want, &guard)
            .await;
        let (capture, tuned) = match moved {
            Ok(r) => r,
            Err(e) => {
                let (afters, released) = marks.settle(&guard).await;
                // The old lease is back; but the run may have ended meanwhile (a port
                // error took a while) and released a lease that was set aside then:
                // the restored one must not outlive the job.
                self.inner.release_unless_live(id);
                drop(guard);
                let idle = released.then_some(port);
                self.inner.after_refused(&rec.source, afters, idle).await;
                return Err(match e {
                    LeaseError::Port(p) => NodeError::SourcePort(rec.source.clone(), p),
                    e => NodeError::Lease(e),
                });
            }
        };
        // The lease has moved (and a tune displaced the elastic jobs): the rest runs on
        // the node's own task, which owns the gate, the marks and the restart lock.
        let (inner, id, kind) = (self.inner.clone(), id.clone(), kind.clone());
        let source = rec.source.clone();
        let rest = async move {
            let _restart = restart;
            let mut holds = Holds::new(&inner);
            if tuned {
                // The job's own launch finds its lease inside the new capture and tunes
                // nothing, so nobody else relaunches the elastic jobs.
                holds.displace(&rec.source, Some(&id));
            }
            let bin_rate = match tuned {
                true => {
                    let moving = (std::slice::from_ref(&id), want);
                    inner.decide_bank(&rec.source, capture, Some(moving))
                }
                false => inner.bank_bin_rate(&rec.source, capture),
            };
            let graph = kind
                .reexpand_carrying(
                    &rec.source,
                    want,
                    capture.bandwidth_hz,
                    bin_rate,
                    &rec.graph,
                    rec.start_opts(),
                    &rec.options,
                    &inner.modes(),
                    &RETUNE_CARRIED_PARAMS,
                )
                .map_err(NodeError::Expand)
                // A watch's decoder keeps its feed (`JobRecord::sinks`).
                .and_then(|g| inner.sinked(g, &rec.sinks));
            let graph = match graph {
                Ok(g) => g,
                Err(e) => {
                    // Best effort: the old band back, the job still running on it.
                    let back = inner
                        .leases
                        .retune_locked(port.as_ref(), &id, rec.tuning, &guard)
                        .await;
                    if back.is_ok_and(|(_, t)| t) {
                        holds.displace(&rec.source, Some(&id));
                    }
                    let (afters, released) = marks.settle(&guard).await;
                    // As above: no lease outlives a run that ended meanwhile.
                    inner.release_unless_live(&id);
                    drop(guard);
                    for after in afters {
                        inner.after_gate(after).await;
                    }
                    if released {
                        inner.leases.idle_if_unheld(port.as_ref()).await;
                    }
                    holds.relaunch_displaced().await;
                    return Err(e);
                }
            };
            let new = JobRecord {
                graph,
                tuning: want,
                capture_rate_hz: Some(capture.bandwidth_hz.0),
                operator_graph: false,
                ..rec
            };
            // Before the run stops: its attached jobs' supervisors keep them `Running`.
            held_pause(holds.hold(&id), &inner).await;
            let (r, after) = inner.relaunch_in_place(new, Some(&guard)).await;
            let (afters, released) = marks.settle(&guard).await;
            // Under the gate still: a rider attached to a held rider waits for its
            // relaunch instead of reading the stream it left.
            holds.relaunch_attached().await;
            drop(guard);
            inner.after_gate(after).await;
            for after in afters {
                inner.after_gate(after).await;
            }
            holds.relaunch_displaced().await;
            if r.is_err() || released {
                // The relaunch failed or was stopped meanwhile: its lease is gone.
                inner.leases.idle_if_unheld(port.as_ref()).await;
            }
            r
        };
        self.inner.on_move_task(&source, rest).await
    }

    /// [`Node::job_retune`] of `id`, a member of the Send to group `group` on `source`:
    /// the whole group moves as one lease move. The restart locks of exactly the members
    /// running once the gate is held, then the gate (other holders of the source are not
    /// locked); each member's handler settled, oldest first, as a restart settles it
    /// ([`Inner::rehandle`]: a handler another member runs is passed over), before
    /// anything is stopped or moved (a member that cannot be settled refuses the whole
    /// retune, naming it, nothing moved); the `replace` jobs stopped (a member among
    /// them is refused); every member's lease moved to `want` together
    /// ([`crate::lease::LeaseManager::retune_group_locked`]: one tune at most, a
    /// conflict naming only holders outside the group, every lease put back); then each
    /// member expanded again and relaunched in place under the one gate, `id` first and
    /// the others oldest first. A member whose expansion or relaunch fails is `Failed`
    /// with the reason and the others stand; it is not recovered on its own. Once the
    /// gate is let go a tune relaunches the elastic jobs once, and every member's
    /// attached jobs are relaunched on it. The result is `id`'s relaunch's. A member
    /// stopped by the time the gate is taken is left out.
    async fn group_retune(
        &self,
        id: &JobId,
        group: &JobId,
        source: &SourceId,
        want: Tuning,
        replace: &[JobId],
    ) -> Result<(), NodeError> {
        let port = self
            .port(source)
            .ok_or_else(|| NodeError::UnknownSource(source.clone()))?;
        let (members, restarts, guard) = self.inner.group_restarts_then_gate(group, source).await;
        if !members.iter().any(|r| &r.id == id) {
            // Stopped (or ended) since the op's check: say so, as that check does.
            let state = self
                .inner
                .jobs
                .lock()
                .unwrap()
                .get(id)
                .map(|e| e.record.state.clone());
            return Err(NodeError::Other(match state {
                Some(s) if s != JobState::Running => {
                    let v = serde_json::to_value(&s).unwrap_or_default();
                    format!(
                        "job {} is {}",
                        id.0,
                        v["status"].as_str().unwrap_or_default()
                    )
                }
                _ => format!(
                    "job {} is not running in this node (one-shot: use --node against zeta serve)",
                    id.0
                ),
            }));
        }
        // Checked before the gate too; a member may have joined since.
        if let Some(m) = members.iter().find(|r| replace.contains(&r.id)) {
            return Err(NodeError::Other(crate::ops::group_replace_refusal(&m.id)));
        }
        // Every member's handler, oldest first, before anything is stopped or moved.
        let mut settled = Vec::with_capacity(members.len());
        for mut rec in members {
            if let Err(e) = self.inner.rehandle(&mut rec) {
                return Err(match &rec.id == id {
                    true => e,
                    false => NodeError::Other(format!(
                        "job {}, a member of the retuned job's group: {e}",
                        rec.id.0
                    )),
                });
            }
            settled.push(rec);
        }
        if !replace.is_empty() {
            self.replace_holders(source, replace, &guard).await?;
        }
        let ids: Vec<JobId> = settled.iter().map(|r| r.id.clone()).collect();
        // Marked before the tune: a bank-path run fails at the new band's first block.
        let marks = self.inner.mark_for_move(source, &ids);
        let moved = self
            .inner
            .leases
            .retune_group_locked(port.as_ref(), &ids, want, &guard)
            .await;
        let (capture, tuned) = match moved {
            Ok(m) => m,
            Err(e) => {
                let (afters, released) = marks.settle(&guard).await;
                // As for one job: no restored lease outlives a run that ended meanwhile.
                for m in &ids {
                    self.inner.release_unless_live(m);
                }
                drop(guard);
                let idle = released.then_some(port);
                self.inner.after_refused(source, afters, idle).await;
                return Err(match e {
                    LeaseError::Port(p) => NodeError::SourcePort(source.clone(), p),
                    e => NodeError::Lease(e),
                });
            }
        };
        // The leases have moved: the rest runs on the node's own task, as for one job.
        let (inner, id, src) = (self.inner.clone(), id.clone(), source.clone());
        let rest = async move {
            let (source, _restarts) = (&src, restarts);
            let mut holds = Holds::new(&inner);
            if tuned {
                // The members' launches find their leases inside the new capture and
                // tune nothing, so nobody else relaunches the elastic jobs.
                holds.displace(source, Some(&id));
            }
            let bin_rate = match tuned {
                true => inner.decide_bank(source, capture, Some((ids.as_slice(), want))),
                false => inner.bank_bin_rate(source, capture),
            };
            let modes = inner.modes();
            // The job named first, then the others oldest first (the sort is stable).
            settled.sort_by_key(|r| r.id != id);
            let mut named = Ok(());
            let mut failed = false;
            let mut afters = Vec::new();
            for rec in settled {
                let graph = inner
                    .expandable_kind(&rec.kind)
                    .ok_or_else(|| {
                        NodeError::Other(format!("{} is not a kind the node expands", rec.kind))
                    })
                    .and_then(|kind| {
                        kind.reexpand_carrying(
                            source,
                            want,
                            capture.bandwidth_hz,
                            bin_rate,
                            &rec.graph,
                            rec.start_opts(),
                            &rec.options,
                            &modes,
                            &RETUNE_CARRIED_PARAMS,
                        )
                        .map_err(NodeError::Expand)
                    })
                    .and_then(|g| inner.sinked(g, &rec.sinks));
                let member = rec.id.clone();
                // Before the run stops: its attached jobs' supervisors keep them `Running`.
                holds.hold(&member);
                let r = match graph {
                    Ok(graph) => {
                        let new = JobRecord {
                            graph,
                            tuning: want,
                            capture_rate_hz: Some(capture.bandwidth_hz.0),
                            operator_graph: false,
                            ..rec
                        };
                        let (r, after) = inner.relaunch_in_place(new, Some(&guard)).await;
                        afters.push(after);
                        r
                    }
                    Err(e) => {
                        // Its lease has moved with the others: it cannot run on as it was.
                        inner.fail_in_place(&member, &e).await;
                        Err(e)
                    }
                };
                failed |= r.is_err();
                if member == id {
                    named = r;
                }
            }
            let (more, released) = marks.settle(&guard).await;
            afters.extend(more);
            failed |= released;
            // Under the gate still: a rider attached to a held rider waits for its
            // relaunch instead of reading the stream it left.
            holds.relaunch_attached().await;
            drop(guard);
            for after in afters {
                inner.after_gate(after).await;
            }
            holds.relaunch_displaced().await;
            if failed {
                // A relaunch that failed let its lease go: perhaps the last one.
                inner.leases.idle_if_unheld(port.as_ref()).await;
            }
            named
        };
        self.inner.on_move_task(source, rest).await
    }
}

impl Node {
    /// `source_ensure` with `widen`: move `source`'s capture to `want` though jobs
    /// hold it. Under one hold of the source's gate: the `replace` jobs are stopped
    /// (see [`Node::replace_holders`]), the move is decided and the port tuned
    /// ([`crate::lease::LeaseManager::widen_locked`]: every holder's band inside
    /// `want`, else a conflict and nothing changed), then each job holding the
    /// source is relaunched on the new capture under its id, its lease kept
    /// ([`Inner::relaunch_in_place`]: its graph is expanded again for the new rate,
    /// its channel filters and the bank made for the new centre). A relaunch that
    /// fails ends that job `Failed` with the reason and the others go on. Once the
    /// gate is let go the elastic jobs are relaunched on the new capture and the
    /// attached jobs on their inputs' new streams. A source nobody holds, or a
    /// band inside the capture, is as `source_ensure` without `widen`.
    pub async fn source_widen(
        &self,
        source: &SourceId,
        want: Tuning,
        replace: &[JobId],
    ) -> Result<Tuning, NodeError> {
        self.move_capture(source, Some(want), replace, None).await
    }

    /// [`Node::source_widen`] for a `choose`'s step-3 trial under the `widen` lease
    /// setting: no `replace`, and only while something rigid holds the source (read
    /// under the gate, [`crate::lease::LeaseManager::held_band`]), so an unheld radio is
    /// never tuned, and only while `cancel` (the trial's) has not fired once the gate is
    /// taken, so a stopped trial restarts no holder; else `Other(...)`, nothing changed.
    pub(crate) async fn source_widen_held(
        &self,
        source: &SourceId,
        want: Tuning,
        cancel: &CancellationToken,
    ) -> Result<Tuning, NodeError> {
        self.move_capture(source, Some(want), &[], Some(cancel))
            .await
    }

    /// `source_fit`: narrow `source`'s capture to the jobs holding it. Under one hold
    /// of the source's gate the band bounding every rigid lease and the pin is asked
    /// of the port, which grants its narrowest rate that holds it, and each holder is
    /// relaunched on that capture as [`Node::source_widen`] does. A port that grants
    /// the capture it already has restarts nothing. A source no job or pin holds is
    /// `Other("nothing holds source <id>: ...")`.
    pub async fn source_fit(&self, source: &SourceId) -> Result<Tuning, NodeError> {
        self.move_capture(source, None, &[], None).await
    }

    /// The body of [`Node::source_widen`] (`want` given) and [`Node::source_fit`]
    /// (`None`: the band bounding the holders, read under the gate); for a `trial`
    /// (its cancellation) a source nothing rigid holds is refused, and so is any once
    /// the trial is stopped ([`Node::source_widen_held`]).
    async fn move_capture(
        &self,
        source: &SourceId,
        want: Option<Tuning>,
        replace: &[JobId],
        trial: Option<&CancellationToken>,
    ) -> Result<Tuning, NodeError> {
        let port = self
            .port(source)
            .ok_or_else(|| NodeError::UnknownSource(source.clone()))?;
        // The holders' restart locks (held until their attached jobs are relaunched),
        // then the gate.
        let (restarts, guard) = self.inner.restarts_then_gate(source).await;
        let narrow = want.is_none();
        if trial.is_some_and(CancellationToken::is_cancelled) {
            return Err(NodeError::Other(format!(
                "the trial on source {} was stopped: nothing was changed",
                source.0
            )));
        }
        let want = match (want, self.inner.leases.held_band(source, &guard)) {
            (Some(_), None) if trial.is_some() => {
                return Err(NodeError::Other(format!(
                    "nothing holds source {}: a trial never tunes an unheld radio",
                    source.0
                )));
            }
            (Some(w), _) => w,
            (None, Some(b)) => b,
            (None, None) => {
                return Err(NodeError::Other(format!(
                    "nothing holds source {}: its capture is fitted to a job when one starts",
                    source.0
                )));
            }
        };
        if !replace.is_empty()
            && let Err(e) = self.replace_holders(source, replace, &guard).await
        {
            drop(guard);
            if !matches!(e, NodeError::UnknownJob(_) | NodeError::Other(_)) {
                self.idle_if_unheld(port.as_ref()).await;
            }
            return Err(e);
        }
        // Before anything moves: a holder whose graph cannot be made for a capture of
        // the width asked would fail at its restart, so the widen is refused instead.
        // (The port may grant a wider rate still; the restart then decides.)
        let outside = port.current().is_none_or(|c| {
            let edges = |t: &Tuning| {
                let half = t.bandwidth_hz.0 / 2;
                (
                    t.center_hz.0.saturating_sub(half),
                    t.center_hz.0.saturating_add(half),
                )
            };
            let ((wl, wh), (cl, ch)) = (edges(&want), edges(&c));
            wl < cl || wh > ch
        });
        if outside && !narrow {
            for (id, _) in self.inner.leases.holders(source) {
                let rec = self
                    .inner
                    .jobs
                    .lock()
                    .unwrap()
                    .get(&id)
                    .map(|e| e.record.clone());
                let Some(rec) = rec.filter(|r| !r.operator_graph) else {
                    continue;
                };
                let Some(kind) = self.inner.expandable_kind(&rec.kind) else {
                    continue;
                };
                if let Err(e) = kind.reexpand(
                    &rec.source,
                    rec.tuning,
                    want.bandwidth_hz,
                    None,
                    &rec.graph,
                    rec.start_opts(),
                    &rec.options,
                    &self.inner.modes(),
                ) {
                    drop(guard);
                    if !replace.is_empty() {
                        self.idle_if_unheld(port.as_ref()).await;
                    }
                    return Err(NodeError::Other(format!(
                        "job {} ({}) cannot run on a {} Hz capture: {e}; nothing was changed",
                        id.0, rec.kind, want.bandwidth_hz.0
                    )));
                }
            }
        }
        // Marked before the tune: a bank-path run fails at the new band's first block,
        // and would otherwise end before its turn to be relaunched below.
        let holding = self.inner.leases.standing_holders(source);
        let marks = self.inner.mark_for_move(source, &holding);
        let moved = self
            .inner
            .leases
            .widen_locked(port.as_ref(), want, narrow, &guard)
            .await;
        let (got, tuned, holders) = match moved {
            Ok(m) => m,
            Err(e) => {
                let (afters, released) = marks.settle(&guard).await;
                drop(guard);
                // What the settle left for after the gate, on the node's own task (see
                // `Inner::after_refused`), the fault noted between as before.
                let inner = self.inner.clone();
                let src = source.clone();
                let idle = (!replace.is_empty() || released).then_some(port);
                let rest = async move {
                    for after in afters {
                        inner.after_gate(after).await;
                    }
                    let e = match e {
                        LeaseError::Port(p) => {
                            inner.note_fault_if_faulted(&src);
                            NodeError::SourcePort(src, p)
                        }
                        e => NodeError::Lease(e),
                    };
                    if let Some(port) = idle {
                        inner.leases.idle_if_unheld(port.as_ref()).await;
                    }
                    Err(e)
                };
                return self.inner.on_move_task(source, rest).await;
            }
        };
        // The capture has moved: the rest runs on the node's own task, as a retune's.
        let (inner, src) = (self.inner.clone(), source.clone());
        let rest = async move {
            let (source, _restarts) = (&src, restarts);
            let mut holds = Holds::new(&inner);
            if tuned {
                // The holders' launches find their leases inside the new capture and
                // tune nothing, so nobody else relaunches the elastic jobs.
                holds.displace(source, None);
                inner.decide_bank(source, got, None);
            }
            let mut afters = Vec::new();
            let mut failed = false;
            for id in &holders {
                // A holder that is no running job here (a band a starting set holds)
                // has no run to restart.
                let rec = {
                    let jobs = inner.jobs.lock().unwrap();
                    jobs.get(id)
                        .filter(|e| e.cancel.is_some() && e.record.state == JobState::Running)
                        .map(|e| e.record.clone())
                };
                let Some(rec) = rec else {
                    continue;
                };
                // Before the run stops: its attached jobs' supervisors keep them `Running`.
                held_pause(holds.hold(id), &inner).await;
                let (r, after) = inner.relaunch_in_place(rec, Some(&guard)).await;
                failed |= r.is_err();
                afters.push(after);
            }
            let (more, released) = marks.settle(&guard).await;
            afters.extend(more);
            failed |= released;
            // Under the gate still: a rider attached to a held rider waits for its
            // relaunch instead of reading the stream it left.
            holds.relaunch_attached().await;
            drop(guard);
            for after in afters {
                inner.after_gate(after).await;
            }
            holds.relaunch_displaced().await;
            if failed {
                // A relaunch that failed let its lease go: perhaps the last one.
                inner.leases.idle_if_unheld(port.as_ref()).await;
            }
            Ok(got)
        };
        self.inner.on_move_task(source, rest).await
    }
}

impl Inner {
    /// Wait for job `id`'s restart lock (see [`Inner::restarts`]) and hold it until the
    /// guard drops; `None` (nothing held) for a job the node has no record of. Never
    /// called while holding a source's gate.
    pub(super) async fn restart_guard(&self, id: &JobId) -> Option<OwnedMutexGuard<()>> {
        let lock = {
            let jobs = self.jobs.lock().unwrap();
            if !jobs.contains_key(id) {
                return None;
            }
            self.restarts
                .lock()
                .unwrap()
                .entry(id.clone())
                .or_default()
                .clone()
        };
        Some(lock.lock_owned().await)
    }

    /// The restart locks of every job holding `source` (in id order), then its gate,
    /// for a capture move, which learns the holders it restarts only under the gate. A
    /// holder that took its lease while the locks were taken (it holds none of them)
    /// lets everything go and the round is taken again, so no lock is ever waited for
    /// under the gate.
    pub(super) async fn restarts_then_gate(
        &self,
        source: &SourceId,
    ) -> (Vec<OwnedMutexGuard<()>>, OwnedMutexGuard<()>) {
        loop {
            let mut ids: Vec<JobId> = self
                .leases
                .holders(source)
                .into_iter()
                .map(|(id, _)| id)
                .collect();
            ids.sort();
            ids.dedup();
            let mut locked = Vec::new();
            let mut guards = Vec::new();
            for id in ids {
                if let Some(g) = self.restart_guard(&id).await {
                    guards.push(g);
                    locked.push(id);
                }
            }
            let gate = self.leases.gate_guard(source).await;
            let covered = {
                let jobs = self.jobs.lock().unwrap();
                self.leases
                    .holders(source)
                    .iter()
                    .all(|(id, _)| locked.contains(id) || !jobs.contains_key(id))
            };
            if covered {
                return (guards, gate);
            }
        }
    }

    /// The Send to group `id` is retuned with, and its source: `id` runs here (a live
    /// run, `Running`) in a group with another member running here on its source. `None`
    /// for a job in no group, or alone in its group: the retune is the one job's.
    pub(super) fn retuned_group(&self, id: &JobId) -> Option<(JobId, SourceId)> {
        let jobs = self.jobs.lock().unwrap();
        let rec = &jobs
            .get(id)
            .filter(|e| e.cancel.is_some() && e.record.state == JobState::Running)?
            .record;
        let group = rec.group.clone()?;
        let others = jobs.values().any(|e| {
            e.record.id != *id
                && e.cancel.is_some()
                && e.record.state == JobState::Running
                && e.record.group.as_ref() == Some(&group)
                && e.record.source == rec.source
        });
        others.then(|| (group, rec.source.clone()))
    }

    /// The records of the members of the Send to group `group` running here on
    /// `source` (a live run, `Running`), oldest first.
    fn running_members(&self, group: &JobId, source: &SourceId) -> Vec<JobRecord> {
        let jobs = self.jobs.lock().unwrap();
        let mut v: Vec<JobRecord> = jobs
            .values()
            .filter(|e| {
                e.cancel.is_some()
                    && e.record.state == JobState::Running
                    && e.record.group.as_ref() == Some(group)
                    && &e.record.source == source
            })
            .map(|e| e.record.clone())
            .collect();
        v.sort_by(|a, b| {
            a.created_ns
                .0
                .cmp(&b.created_ns.0)
                .then_with(|| a.id.0.cmp(&b.id.0))
        });
        v
    }

    /// [`Inner::restarts_then_gate`] for a Send to group's retune: the restart locks of
    /// the members of `group` running on `source` (in id order), then its gate, and the
    /// members running under it, oldest first. Only the members are locked, never the
    /// source's other holders. A member that started while the locks were taken (it
    /// holds none of them) lets everything go and the round is taken again, so no lock
    /// is ever waited for under the gate; one that stopped meanwhile is left out.
    pub(super) async fn group_restarts_then_gate(
        &self,
        group: &JobId,
        source: &SourceId,
    ) -> (
        Vec<JobRecord>,
        Vec<OwnedMutexGuard<()>>,
        OwnedMutexGuard<()>,
    ) {
        loop {
            let mut ids: Vec<JobId> = self
                .running_members(group, source)
                .into_iter()
                .map(|r| r.id)
                .collect();
            ids.sort();
            let mut locked = Vec::new();
            let mut guards = Vec::new();
            for id in ids {
                if let Some(g) = self.restart_guard(&id).await {
                    guards.push(g);
                    locked.push(id);
                }
            }
            let gate = self.leases.gate_guard(source).await;
            let members = self.running_members(group, source);
            if members.iter().all(|r| locked.contains(&r.id)) {
                return (members, guards, gate);
            }
        }
    }

    /// Replace the live run of the job `rec.id` by a launch of `rec` under the same
    /// id, the record staying `Running` and the lease held throughout: the old run's
    /// supervisor, seeing `relaunch` (see [`super::JobEntry::relaunch`]), releases
    /// nothing but its streams and idles nothing. With `gate` (the source's gate,
    /// held by the caller) the launch leases under it, as [`Inner::launch_gated`]
    /// does, and what must wait for the gate is returned. The old run is awaited
    /// through its `ended` (released and unregistered), never its supervisor's handle,
    /// so a supervisor that goes on to idle the port (a run that ended on its own)
    /// cannot deadlock on the gate held here. A launch that fails releases the lease
    /// and ends the job `Failed` with the reason; the port is not idled here (the
    /// caller idles it once the gate is let go). A job without a live run (stopped
    /// meanwhile) is `Stopped`, its lease released and nothing else done.
    ///
    /// [`Inner::relaunch_elastic`] does the same for the elastic jobs a tune moved.
    pub(super) async fn relaunch_in_place(
        self: &Arc<Self>,
        rec: JobRecord,
        gate: Option<&OwnedMutexGuard<()>>,
    ) -> (Result<(), NodeError>, AfterGate) {
        let id = rec.id.clone();
        let run = match self.end_for_relaunch(&id).await {
            Ok(run) => run,
            Err(e) => return (Err(e), AfterGate::Nothing),
        };
        #[cfg(feature = "test-fixtures")]
        crate::test_fixtures::pause("relaunch").await;
        let (r, after) = self.launch_gated(rec, gate, None).await;
        if let Err(e) = &r {
            self.fail_relaunch(&id, run, e);
        }
        (r, after)
    }

    /// End the live run of `id` as [`Inner::relaunch_in_place`] does before its
    /// launch, then end the job `Failed` with `e`, the reason its relaunch could not be
    /// made (a graph that cannot be expanded for the band its lease moved to): its lease
    /// released, the port not idled here. A job without a live run is as there.
    pub(super) async fn fail_in_place(&self, id: &JobId, e: &NodeError) {
        if let Ok(run) = self.end_for_relaunch(id).await {
            self.fail_relaunch(id, run, e);
        }
    }

    /// The first half of [`Inner::relaunch_in_place`]: the live run of `id` (run
    /// number returned) stopped for a relaunch and awaited through its `ended`; a job
    /// without one is `Stopped`, its lease released.
    async fn end_for_relaunch(&self, id: &JobId) -> Result<u64, NodeError> {
        let (run, ended) = {
            let mut jobs = self.jobs.lock().unwrap();
            let Some(e) = jobs
                .get_mut(id)
                .filter(|e| e.cancel.is_some() && e.record.state == JobState::Running)
            else {
                // Stopped since the caller looked: no run holds the lease the caller
                // may have moved for it.
                drop(jobs);
                self.leases.release(id);
                return Err(NodeError::Stopped(id.clone()));
            };
            e.relaunch = true;
            if let Some(cancel) = e.cancel.take() {
                cancel.cancel();
            }
            // Detached, never awaited: see below.
            drop(e.done.take());
            (e.run, e.ended.clone())
        };
        // Wait for the run to release and unregister (its `ended` closes), never for
        // its supervisor to return: a run that ended on its own just before `relaunch`
        // was set goes on to idle the port, which takes the source's gate the caller
        // may hold (as a gated stop waits, see `Inner::stop_with`). Such a run is
        // recorded ended, and `record_running` then refuses the relaunch as `Stopped`.
        if let Some(mut ended) = ended {
            let _ = ended.changed().await;
        }
        Ok(run)
    }

    /// A relaunch of `id` (its run `run` ended by [`Inner::end_for_relaunch`]) that
    /// could not be made: the lease released and the job `Failed` with `e`.
    fn fail_relaunch(&self, id: &JobId, run: u64, e: &NodeError) {
        if let Some(entry) = self.jobs.lock().unwrap().get_mut(id) {
            entry.relaunch = false;
        }
        self.leases.release(id);
        self.finish(
            id,
            run,
            JobState::Failed {
                reason: e.to_string(),
            },
        );
    }

    /// Mark each of `ids` running here (state `Running`, a live run) for a capture move
    /// ([`super::JobEntry::move_mark`]) before a tune that may move it, under the source's
    /// gate: a run that fails meanwhile (a bank-path channel at the first block of a new
    /// band) then leaves its record `Running` and its lease held for its relaunch, instead
    /// of ending the job before its turn. Only holders whose lease stands through a tune
    /// on `source` are marked: a trial or a scan that gives way ends as it would. The
    /// marks are settled by [`MoveMarks::settle`], or by the guard's drop when the move is
    /// cut short.
    pub(super) fn mark_for_move(self: &Arc<Self>, source: &SourceId, ids: &[JobId]) -> MoveMarks {
        let standing = self.leases.standing_holders(source);
        let mut jobs = self.jobs.lock().unwrap();
        let marked = ids
            .iter()
            .filter(|id| standing.contains(id))
            .filter_map(|id| {
                let e = jobs
                    .get_mut(id)
                    .filter(|e| e.cancel.is_some() && e.record.state == JobState::Running)?;
                e.move_mark = true;
                e.move_failed = None;
                Some((id.clone(), e.run))
            })
            .collect();
        MoveMarks {
            inner: self.clone(),
            source: source.clone(),
            marked,
            left: Vec::new(),
            relaunching: None,
            released: false,
        }
    }

    /// Clear the marks still on the runs `marked` (those not relaunched since). Returns
    /// the runs that failed while marked and are still `Running`, each id with its run, to
    /// be relaunched (none once the node's shutdown has begun: the record resumes), those
    /// whose relaunch the move had begun (their run cancelled for it, no launch made: a
    /// move cut short there), each with its run and its `ended`, and whether a lease was
    /// let go: that of a run kept for its relaunch, then stopped.
    fn unmark(&self, marked: &[(JobId, u64)]) -> Unmarked {
        let mut out = Unmarked::default();
        let mut stopped = Vec::new();
        {
            let mut jobs = self.jobs.lock().unwrap();
            for (id, run) in marked {
                let Some(e) = jobs.get_mut(id).filter(|e| e.run == *run && e.move_mark) else {
                    continue;
                };
                e.move_mark = false;
                let kept = e.move_failed.take().is_some();
                let live = e.record.state == JobState::Running;
                if live && e.relaunch && e.cancel.is_none() {
                    e.relaunch = false;
                    out.cut.push((id.clone(), *run, e.ended.clone()));
                } else if kept && !live {
                    stopped.push(id.clone());
                } else if kept && !self.shutdown.is_cancelled() {
                    out.failed.push((id.clone(), *run));
                }
            }
        }
        for id in &stopped {
            self.leases.release(id);
        }
        out.released = !stopped.is_empty();
        out
    }
}

/// A run's `ended` (see [`super::JobEntry::ended`]).
type Ended = Option<tokio::sync::watch::Receiver<()>>;

/// A run whose relaunch a move had begun (its run cancelled for it, no launch made): the
/// job's id, the run and its `ended`.
type Cut = (JobId, u64, Ended);

/// What [`Inner::unmark`] found.
#[derive(Default)]
struct Unmarked {
    failed: Vec<(JobId, u64)>,
    cut: Vec<Cut>,
    released: bool,
}

/// The holders a capture move marked ([`Inner::mark_for_move`]). Settled under the
/// source's gate by [`MoveMarks::settle`]. Dropped unsettled (the move's future dropped
/// inside its lease move, a transport's timeout or a client gone; or the move's own task
/// ended by a panic or the shutdown, [`Inner::on_move_task`]) the marks are cleared at
/// once, and a task of
/// their own relaunches the runs that failed while marked on the capture as it stands,
/// under the gate, and ends `Failed` ("move cut short") a job whose relaunch the move or
/// its settle had begun, so no job stays `Running` with nothing running.
pub(super) struct MoveMarks {
    inner: Arc<Inner>,
    source: SourceId,
    marked: Vec<(JobId, u64)>,
    /// Failed runs the settle has yet to relaunch, each id with its run.
    left: Vec<(JobId, u64)>,
    /// The run the settle is relaunching now: cut short there if the settle is dropped.
    relaunching: Option<Cut>,
    /// A lease let go that no settle has reported yet.
    released: bool,
}

impl MoveMarks {
    /// After a move's relaunches, or a move refused, under the source's gate (`gate`):
    /// clear the marks left on runs not relaunched since. A run that failed while marked
    /// is relaunched in place on the record it has (a refused move: the old capture),
    /// unless a later run took the job; a launch that fails ends the job `Failed` with
    /// the reason. A job stopped meanwhile
    /// stays stopped, and a lease kept for it is let go. Also what is left for after the
    /// gate, and whether a lease was let go (the caller idles the port then).
    pub(super) async fn settle(mut self, gate: &OwnedMutexGuard<()>) -> (Vec<AfterGate>, bool) {
        let found = self.inner.unmark(&std::mem::take(&mut self.marked));
        self.left = found.failed;
        // None after a move's own relaunches (each one made or failed); ended as a cut.
        self.released = found.released || !found.cut.is_empty();
        self.inner.end_cut(found.cut).await;
        let mut afters = Vec::new();
        while let Some((id, run)) = self.left.pop() {
            let Some((rec, ended)) = self.inner.kept_run(&id, run) else {
                continue;
            };
            self.relaunching = Some((id, run, ended));
            let (r, after) = self.inner.relaunch_in_place(rec, Some(gate)).await;
            self.relaunching = None;
            // A launch that failed, or a job stopped meanwhile: its lease was let go.
            self.released |= r.is_err();
            afters.push(after);
        }
        (afters, std::mem::take(&mut self.released))
    }
}

impl Inner {
    /// The record of job `id` to relaunch for its run `run`, kept for a move's settle (see
    /// [`Inner::unmark`]), read under the source's gate the caller holds, with the run's
    /// `ended`. `None` when a later run took the entry (a retune or a restart since): that
    /// run holds the record and the lease, and is left alone. A job stopped since is
    /// returned too: its relaunch in place then lets go of the lease kept for the run.
    fn kept_run(&self, id: &JobId, run: u64) -> Option<(JobRecord, Ended)> {
        let jobs = self.jobs.lock().unwrap();
        let e = jobs.get(id).filter(|e| e.run == run)?;
        Some((e.record.clone(), e.ended.clone()))
    }

    /// Whether the relaunch of `cut` that a settle had begun was left there: the job still
    /// `Running` on that run, the run cancelled for the relaunch and no launch made. Its
    /// `relaunch` is then cleared, for [`Inner::end_cut`] to end it.
    fn left_cut(&self, (id, run, _): &Cut) -> bool {
        let mut jobs = self.jobs.lock().unwrap();
        let Some(e) = jobs.get_mut(id).filter(|e| {
            e.run == *run && e.relaunch && e.cancel.is_none() && e.record.state == JobState::Running
        }) else {
            return false;
        };
        e.relaunch = false;
        true
    }

    /// End each job of `cut`, whose relaunch a move cut short had begun (see
    /// [`Inner::unmark`]), once its run has released: `Failed`, "move cut short", its
    /// lease released. Once the node's shutdown has begun the record stays `Running`, to
    /// resume. A run's `ended` closes before it idles the port, so this may wait under
    /// the gate.
    async fn end_cut(&self, cut: Vec<Cut>) {
        for (id, run, ended) in cut {
            if let Some(mut ended) = ended {
                let _ = ended.changed().await;
            }
            if self.shutdown.is_cancelled() {
                continue;
            }
            let e = NodeError::Other("move cut short".into());
            self.fail_relaunch(&id, run, &e);
        }
    }
}

impl Drop for MoveMarks {
    fn drop(&mut self) {
        let found = self.inner.unmark(&std::mem::take(&mut self.marked));
        self.left.extend(found.failed);
        let mut cut = found.cut;
        // The settle was dropped inside a relaunch, its run already ended for it.
        if let Some(c) = self.relaunching.take().filter(|c| self.inner.left_cut(c)) {
            cut.push(c);
        }
        self.released |= found.released || !cut.is_empty();
        if self.left.is_empty() && !self.released {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (inner, source) = (self.inner.clone(), self.source.clone());
        let (left, mut idle) = (std::mem::take(&mut self.left), self.released);
        rt.spawn(async move {
            inner.end_cut(cut).await;
            #[cfg(feature = "test-fixtures")]
            crate::test_fixtures::pause("cut_settle").await;
            let gate = inner.leases.gate_guard(&source).await;
            // The node is stopping: the records stay `Running`, to resume.
            if inner.shutdown.is_cancelled() {
                return;
            }
            let mut afters = Vec::new();
            for (id, run) in left {
                // Read again under the gate: a later run of the job is left alone.
                let Some((rec, _)) = inner.kept_run(&id, run) else {
                    continue;
                };
                let (r, after) = inner.relaunch_in_place(rec, Some(&gate)).await;
                idle |= r.is_err();
                afters.push(after);
            }
            drop(gate);
            for after in afters {
                inner.after_gate(after).await;
            }
            let port = inner.ports.read().unwrap().get(&source).cloned();
            if let Some(port) = port.filter(|_| idle) {
                inner.leases.idle_if_unheld(port.as_ref()).await;
            }
        });
    }
}

impl Inner {
    /// Run `rest`, what is left of a capture move on `source` once its lease move has
    /// returned, on a task the node owns, and wait for it. From there the move holds and
    /// displaces jobs (attached jobs held for their input's relaunch, elastic jobs a tune
    /// moved), and its relaunches and the release of those holds must not hang on the
    /// caller: a caller dropped meanwhile (a transport's timeout, a client gone) leaves
    /// the task to finish, and one that waits reads the move's result as before.
    ///
    /// `rest` owns what the move holds: the source's gate, the move's marks
    /// ([`MoveMarks`]), the restart locks and the [`Holds`]. The gate is let go where
    /// `rest` lets it go, once the marks are settled under it, and never by the caller;
    /// if `rest` ends before that (a panic, the shutdown) the gate goes with it, the
    /// marks settle as dropped ones do and the holds are let go by their own drop.
    ///
    /// The node's shutdown ends the task where it is: `rest` is dropped, what it held is
    /// left as a shutdown leaves it for the resume, and the caller is told
    /// `Other("the node is shutting down: ...")`. A task that panicked is `Other` too.
    pub(super) async fn on_move_task<T: Send + 'static>(
        self: &Arc<Self>,
        source: &SourceId,
        rest: impl Future<Output = Result<T, NodeError>> + Send + 'static,
    ) -> Result<T, NodeError> {
        let (shutdown, src) = (self.shutdown.clone(), source.clone());
        let task = tokio::spawn(async move {
            tokio::select! {
                biased;
                r = rest => r,
                () = shutdown.cancelled() => Err(NodeError::Other(format!(
                    "the node is shutting down: the move on source {} is left to resume",
                    src.0
                ))),
            }
        });
        task.await.unwrap_or_else(|e| {
            Err(NodeError::Other(format!(
                "the move on source {} ended: {e}",
                source.0
            )))
        })
    }

    /// The end of a capture move its lease move refused, once the gate is let go: what
    /// the marks' settle left for after the gate (`afters`), then the port idled when
    /// `idle` is given, on the node's own task ([`Inner::on_move_task`]).
    async fn after_refused(
        self: &Arc<Self>,
        source: &SourceId,
        afters: Vec<AfterGate>,
        idle: Option<Arc<dyn Port>>,
    ) {
        if afters.is_empty() && idle.is_none() {
            return;
        }
        let inner = self.clone();
        let rest = async move {
            for after in afters {
                inner.after_gate(after).await;
            }
            if let Some(port) = idle {
                inner.leases.idle_if_unheld(port.as_ref()).await;
            }
            Ok(())
        };
        let _ = self.on_move_task(source, rest).await;
    }
}

/// The `move_held` pause point ([`crate::test_fixtures::pause_at_on`]) when `held`, the
/// move having just held a job's attached jobs; nothing without `test-fixtures`.
async fn held_pause(held: bool, inner: &Arc<Inner>) {
    #[cfg(feature = "test-fixtures")]
    if held {
        crate::test_fixtures::pause_on("move_held", inner.pause_key).await;
    }
    #[cfg(not(feature = "test-fixtures"))]
    let _ = (held, inner);
}

/// What a capture move holds for after its gate: the attached jobs it held
/// ([`Inner::hold_attached`]), each with its run, and, once a tune displaced them, the
/// source whose elastic jobs it relaunches (but the one job named). Let go in the move's
/// order by [`Holds::relaunch_displaced`] and [`Holds::relaunch_attached`]. Dropped
/// before (a panic on the move's task) a task of its own relaunches what is left, the
/// elastic jobs first; once the node's shutdown has begun nothing is done, and the
/// records resume.
struct Holds {
    inner: Arc<Inner>,
    attached: Vec<(JobId, u64)>,
    displaced: Option<(SourceId, Option<JobId>)>,
}

impl Holds {
    fn new(inner: &Arc<Inner>) -> Self {
        Self {
            inner: inner.clone(),
            attached: Vec::new(),
            displaced: None,
        }
    }

    /// Hold the jobs attached to `input`; whether it has any.
    fn hold(&mut self, input: &JobId) -> bool {
        let held = self.inner.hold_attached(input);
        let any = !held.is_empty();
        self.attached.extend(held);
        any
    }

    /// A tune displaced the elastic jobs on `source`: all but `except` are relaunched.
    fn displace(&mut self, source: &SourceId, except: Option<&JobId>) {
        self.displaced = Some((source.clone(), except.cloned()));
    }

    /// Relaunch the elastic jobs a tune displaced, if one did. Never under the gate.
    async fn relaunch_displaced(&mut self) {
        if let Some((source, except)) = self.displaced.take() {
            #[cfg(feature = "test-fixtures")]
            crate::test_fixtures::pause_on("move_displaced", self.inner.pause_key).await;
            let _ = self.inner.relaunch_elastic(&source, except.as_ref()).await;
        }
    }

    /// Relaunch the attached jobs held ([`Inner::relaunch_attached`]).
    async fn relaunch_attached(&mut self) {
        let held = std::mem::take(&mut self.attached);
        self.inner.relaunch_attached(held).await;
    }
}

impl Drop for Holds {
    fn drop(&mut self) {
        if self.attached.is_empty() && self.displaced.is_none() {
            return;
        }
        if self.inner.shutdown.is_cancelled() {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let inner = self.inner.clone();
        let (attached, displaced) = (std::mem::take(&mut self.attached), self.displaced.take());
        rt.spawn(async move {
            if let Some((source, except)) = displaced {
                let _ = inner.relaunch_elastic(&source, except.as_ref()).await;
            }
            inner.relaunch_attached(attached).await;
        });
    }
}

impl Inner {
    /// Hold the jobs attached to `input` for a relaunch, transitively: every running one
    /// (state `Running`, a live run) gets `relaunch` (see [`super::JobEntry::relaunch`]),
    /// and so do the jobs attached to those in turn (a packet rider of an IQ rider of the
    /// input), so each supervisor, ending when its input's streams unregister, leaves its
    /// record `Running`. Called before the input's run is stopped; the ids, each with the
    /// run held, are returned parent before child (breadth first), and go to
    /// [`Inner::relaunch_attached`] once the input runs again (or failed to), in that
    /// order, so each is launched onto its parent's new stream.
    pub(super) fn hold_attached(&self, input: &JobId) -> Vec<(JobId, u64)> {
        let mut jobs = self.jobs.lock().unwrap();
        let mut held = Vec::new();
        let mut parents = std::collections::VecDeque::from([input.clone()]);
        while let Some(parent) = parents.pop_front() {
            let children: Vec<(JobId, u64)> = jobs
                .values()
                .filter(|e| {
                    e.record.input.as_ref() == Some(&parent)
                        && e.record.state == JobState::Running
                        && e.cancel.is_some()
                })
                .map(|e| (e.record.id.clone(), e.run))
                .collect();
            for (id, run) in children {
                if let Some(e) = jobs.get_mut(&id) {
                    e.relaunch = true;
                }
                parents.push_back(id.clone());
                held.push((id, run));
            }
        }
        held
    }

    /// Relaunch the attached jobs [`Inner::hold_attached`] held, parent before child,
    /// each under its own id on its input's current streams (the launch repoints
    /// `stream_in`; it takes no lease and no gate). Each held run is cancelled (if still
    /// live) and awaited
    /// through its `ended`, as [`Inner::relaunch_in_place`] does: an attached run has
    /// no port, so its supervisor has nothing left to do once `ended` closes. Only the
    /// run held is touched: an entry a later run took (another restart of the input
    /// relaunched it meanwhile) is left to that run, never cancelled or ended here. A
    /// job the operator stopped meanwhile stays stopped; a launch that fails (the input
    /// not running) ends the job `Failed` with the reason.
    pub(super) async fn relaunch_attached(self: &Arc<Self>, held: Vec<(JobId, u64)>) {
        for (id, run) in held {
            let ended = {
                let mut jobs = self.jobs.lock().unwrap();
                let Some(e) = jobs.get_mut(&id).filter(|e| e.run == run) else {
                    continue;
                };
                // Taken before the launch, or `record_running` refuses it as
                // `already running a launch`.
                if let Some(cancel) = e.cancel.take() {
                    cancel.cancel();
                }
                drop(e.done.take());
                e.ended.clone()
            };
            if let Some(mut ended) = ended {
                let _ = ended.changed().await;
            }
            let (input_stopped, rec) = {
                let mut jobs = self.jobs.lock().unwrap();
                let Some(e) = jobs.get_mut(&id).filter(|e| e.run == run) else {
                    continue;
                };
                if e.record.state != JobState::Running {
                    // Stopped by the operator meanwhile: it stays so.
                    e.relaunch = false;
                    continue;
                }
                let mut rec = e.record.clone();
                // The record's copy of its input's band follows a retune of the input
                // (the launch persists it).
                let input = rec.input.as_ref().and_then(|i| jobs.get(i));
                if let Some(input) = input {
                    rec.tuning = input.record.tuning;
                }
                // An input the operator stopped during this walk (a held rider stopped
                // before its turn): the rider stops with it, as it does when its input
                // stops on its own.
                let stopped = input.is_some_and(|e| e.record.state == JobState::Stopped);
                (stopped, rec)
            };
            if input_stopped {
                let mut jobs = self.jobs.lock().unwrap();
                if let Some(entry) = jobs.get_mut(&id).filter(|e| e.run == run) {
                    entry.relaunch = false;
                }
                drop(jobs);
                self.finish(&id, run, JobState::Stopped);
                continue;
            }
            let tuning = rec.tuning;
            if let Err(e) = self.launch(rec).await {
                // A launch refused because another relaunch took the id leaves that
                // run's entry alone (`finish` ends only run `run`).
                if let Some(entry) = self
                    .jobs
                    .lock()
                    .unwrap()
                    .get_mut(&id)
                    .filter(|e| e.run == run)
                {
                    entry.relaunch = false;
                    // The `Failed` record keeps the tuning it was asked to run at, its
                    // input's new one (`finish` persists it).
                    if entry.record.state == JobState::Running {
                        entry.record.tuning = tuning;
                    }
                }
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
}

impl Node {
    /// Re-aim the running scan `id` that its source sweeps for itself at `want` (and
    /// `bin_hz`, when given), under one hold of its source's gate. The run's task asks
    /// the source to re-aim its running sweep ([`super::self_sweep::Reaim`],
    /// [`crate::port::SweepRows::retarget`]); granted, the job keeps its id, stream,
    /// claim and `timing`, its record following the new plan. A source that cannot
    /// re-aim (or a scan still waiting for its sweep) is `Unsupported`: the scan is then
    /// relaunched in place at `want` ([`Inner::relaunch_in_place`]), which ends its
    /// sweep and asks the source for a new one (waiting, never stepping, when the source
    /// refuses: it ran as `source`). Any other refusal is `sweep on source <id>:
    /// <reason>`, the scan running on as it was. The caller has checked the method, the
    /// span against the source's `sweep` and `bin_hz`; a job that does not run here is
    /// as [`Node::job_retune`] says.
    pub(crate) async fn retune_self_sweep(
        &self,
        id: &JobId,
        want: Tuning,
        bin_hz: Option<u64>,
    ) -> Result<(), NodeError> {
        let running = |rec: &JobRecord| {
            NodeError::Other(format!(
                "job {} is not running in this node (one-shot: use --node against zeta serve)",
                rec.id.0
            ))
        };
        let source = {
            let jobs = self.inner.jobs.lock().unwrap();
            let e = jobs
                .get(id)
                .ok_or_else(|| NodeError::UnknownJob(id.clone()))?;
            if e.cancel.is_none() || e.record.state != JobState::Running {
                return Err(running(&e.record));
            }
            e.record.source.clone()
        };
        let port = self
            .port(&source)
            .ok_or_else(|| NodeError::UnknownSource(source.clone()))?;
        let guard = self.inner.leases.gate_guard(&source).await;
        // Read again under the gate: the run whose task is asked is the live one.
        let (rec, reaim) = {
            let jobs = self.inner.jobs.lock().unwrap();
            let e = jobs
                .get(id)
                .ok_or_else(|| NodeError::UnknownJob(id.clone()))?;
            if e.cancel.is_none() || e.record.state != JobState::Running {
                return Err(running(&e.record));
            }
            (e.record.clone(), e.reaim.clone())
        };
        let answer = match reaim {
            Some(tx) => {
                let (reply, answer) = tokio::sync::oneshot::channel();
                let asked = super::self_sweep::Reaim {
                    span: want,
                    bin_hz,
                    reply,
                };
                match tx.send(asked).await {
                    // Dropped unanswered: the run is ending; the relaunch below says how.
                    Ok(()) => answer.await.unwrap_or_else(|_| {
                        Err(PortError::Unsupported("the scan's sweep ended".into()))
                    }),
                    Err(_) => Err(PortError::Unsupported("the scan's sweep ended".into())),
                }
            }
            None => Err(PortError::Unsupported(
                "the scan has no sweep to re-aim".into(),
            )),
        };
        match answer {
            Ok(_) => Ok(()),
            Err(PortError::Unsupported(_)) => {
                let mut new = JobRecord {
                    tuning: want,
                    ..rec
                };
                if let Some(b) = bin_hz
                    && let Some(p) = new
                        .graph
                        .nodes
                        .iter_mut()
                        .find(|n| n.kind == "fft")
                        .and_then(|n| n.params.as_object_mut())
                {
                    p.insert("bin_hz".into(), b.into());
                }
                // On the node's own task, as a retune's relaunch: a caller dropped
                // meanwhile leaves no run ended without its relaunch, and what the launch
                // left for after the gate is done.
                let inner = self.inner.clone();
                let rest = async move {
                    let (r, after) = inner.relaunch_in_place(new, Some(&guard)).await;
                    drop(guard);
                    inner.after_gate(after).await;
                    if r.is_err() {
                        inner.leases.idle_if_unheld(port.as_ref()).await;
                    }
                    r
                };
                self.inner.on_move_task(&source, rest).await
            }
            Err(e) => Err(NodeError::Other(format!(
                "sweep on source {}: {}",
                source.0,
                match &e {
                    PortError::Io(m) => m.clone(),
                    e => e.to_string(),
                }
            ))),
        }
    }
}
