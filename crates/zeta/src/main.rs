//! `zeta`: the command-line transport over the ZetaSDR operation set.

mod ask;
mod cli;
mod modes_check;
mod node_setup;
mod operating_guide;
mod registers_check;
mod serve_lock;
mod soapy_worker;
mod sources;
mod transport;

use std::process::ExitCode;
use std::time::Duration;

use zeta_core::ops::{Op, OpError};

/// Time a one-shot `job start` keeps the node up so the first blocks flow.
const JOB_START_GRACE: Duration = Duration::from_millis(150);

/// Longest a one-shot ring read waits for the ring to cover its span, and the poll interval.
const RING_WAIT: Duration = Duration::from_secs(5);
const RING_POLL: Duration = Duration::from_millis(20);

/// Longest `--then-tail` waits for the job's streams to appear.
const STREAM_WAIT: Duration = Duration::from_secs(2);

/// How long past its recording's length and its drain bound a local `capture decode` waits
/// for the replay to end (its packet lead, the launch), and the poll interval.
const REPLAY_WAIT_MARGIN: Duration = Duration::from_secs(5);
const REPLAY_POLL: Duration = Duration::from_millis(100);

#[tokio::main]
async fn main() -> ExitCode {
    // Usage errors exit 1, not clap's 2: exit 2 is reserved for `OpError`.
    let cli = match cli::Cli::try_parse_checked() {
        Ok(c) => c,
        Err(e) => {
            let _ = e.print();
            return if e.use_stderr() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    if let cli::Command::OperatingGuide {
        check,
        skill,
        page,
        file,
    } = cli.command
    {
        return operating_guide::run(check, skill, page, file.as_deref());
    }
    // Device discovery is local to this machine, whatever --node says.
    if let cli::Command::Soapy(cli::SoapyCmd::Find { filter }) = &cli.command {
        return node_setup::soapy_find(filter);
    }
    // The node's own child: it serves one device to its parent, whatever else was given.
    if let cli::Command::SoapyWorker(args) = cli.command {
        return soapy_worker::run(args).await;
    }
    node_setup::set_soapy_in_process(cli.soapy_in_process);
    let cli = match transport::dispatch(cli).await {
        Ok(code) => return code,
        Err(cli) => cli,
    };
    if matches!(
        cli.command,
        cli::Command::Stream(cli::StreamCmd::Save { .. })
    ) {
        return fail(cli::STREAM_SAVE_NEEDS_NODE);
    }
    if matches!(cli.command, cli::Command::Host { probe: true }) {
        return fail(cli::HOST_PROBE_NEEDS_NODE);
    }
    let (sources, plugins) = (cli.sources(), cli.plugins.clone());
    let source_positions = cli.source_positions();
    let mut burst_policy = cli.burst_policy();
    let av_policy = cli.av_policy();
    let state_dir = match cli.state_dir.map_or_else(node_setup::default_state_dir, Ok) {
        Ok(d) => d,
        Err(e) => return fail(&e),
    };
    if let cli::Command::Registers(cli::RegistersCmd::Check {
        provider,
        center_hz,
        bandwidth_hz,
    }) = cli.command
    {
        return registers_check::run(
            &state_dir,
            cli.knowledge_acma.as_ref(),
            cli.registers_dir.as_deref(),
            provider.as_deref(),
            zeta_core::register::Signal {
                center_hz: zeta_core::types::Hz(center_hz),
                bandwidth_hz: zeta_core::types::Hz(bandwidth_hz),
            },
        )
        .await;
    }
    if let cli::Command::Ops(cli::OpsCmd::Tail { lines }) = cli.command {
        return tail_log(&state_dir, "ops.log", lines, |_| true);
    }
    if let cli::Command::Transcripts(cli::TranscriptsCmd::Tail { lines, job }) = cli.command {
        return tail_log(&state_dir, "transcripts.log", lines, |line| {
            job.as_deref().is_none_or(|id| {
                serde_json::from_str::<serde_json::Value>(line)
                    .is_ok_and(|v| v["job"] == id || v["input"] == id)
            })
        });
    }
    if let cli::Command::Events(cli::EventsCmd::Tail {
        lines,
        job,
        source,
        protocol,
        replay,
    }) = cli.command
    {
        return tail_log(&state_dir, "events.log", lines, |line| {
            // A replay's line (`replay: true`) is shown for `--replay`, or when `--job` or
            // `--source replay` is given: a live job's id never matches one, so it names
            // a replay job. A line that does not parse (a torn write) is printed by a
            // tail with no filter, as it always was, and dropped by one with any.
            let named = job.is_some() || source.as_deref() == Some(zeta_core::node::REPLAY_SOURCE);
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                return job.is_none() && source.is_none() && protocol.is_none();
            };
            (replay || named || v["replay"] != true)
                && job.as_deref().is_none_or(|id| v["job"] == id)
                && source.as_deref().is_none_or(|id| v["source"] == id)
                && protocol
                    .as_deref()
                    .is_none_or(|p| v["event"]["protocol"] == p)
        });
    }
    if (cli.command.mutates()
        || matches!(
            cli.command,
            cli::Command::Modes(cli::ModesCmd::Check { .. })
        ))
        && let Some(pid) = serve_lock::owner(&state_dir)
    {
        // A one-shot's reload would read only its own rows: the serving node's are reached
        // through it.
        let how = match cli.command {
            cli::Command::Modes(cli::ModesCmd::Reload) => {
                ": reload its modes with --node URL --secret SECRET"
            }
            _ => "",
        };
        let e = OpError::Other {
            message: format!("zeta serve (pid {pid}) owns this state dir{how}"),
        };
        return print(serde_json::to_string_pretty(&e), 2);
    }
    if let cli::Command::Modes(cli::ModesCmd::Check {
        id,
        strict,
        handler,
        keep,
    }) = cli.command
    {
        return modes_check::run(
            state_dir,
            cli.modes_dir,
            cli.handlers_dir,
            cli.run_dir,
            &plugins,
            id,
            handler,
            strict,
            keep,
        )
        .await;
    }
    if let cli::Command::Handlers(cli::HandlersCmd::List) = cli.command {
        return handlers_list(
            &state_dir,
            cli.modes_dir,
            cli.handlers_dir,
            cli.run_dir,
            &plugins,
        )
        .await;
    }
    let (serve_args, speech_args, secret) = (
        match &cli.command {
            cli::Command::Serve(a) => a.clone(),
            _ => Default::default(),
        },
        cli.speech.clone(),
        cli.secret.clone(),
    );
    let then_tail = cli.command.then_tail();
    let keep = cli.command.keep();
    let plan = cli.command.plan_filter();
    let beside = cli.command.beside_fill();
    let mutates = cli.command.mutates();
    let op = match cli.command.into_op() {
        Ok(op) => op,
        Err(e) => return print(serde_json::to_string_pretty(&e), 2),
    };
    // The state dir's owner is `serve`, or a one-shot while no serve holds it. A
    // one-shot beside a running serve opens the packet, burst and artefact stores
    // read-only, so it never recovers, trims or rewrites what serve is writing,
    // and it never expires the burst store at open. An owning one-shot expires it
    // only when given a policy of its own.
    let owns_state_dir = op.is_none() || serve_lock::owner(&state_dir).is_none();
    burst_policy.expire_at_open = match op {
        None => true,
        Some(_) => burst_policy.expire_at_open && owns_state_dir,
    };
    burst_policy.artefacts_expire_at_open = match op {
        None => true,
        Some(_) => burst_policy.artefacts_expire_at_open && owns_state_dir,
    };
    // `serve` holds the state dir until it exits; the guard removes the lock.
    let serve_held = match op {
        None => match serve_lock::acquire(&state_dir) {
            Ok(l) => Some(l),
            Err(e) => return fail(&e),
        },
        Some(_) => None,
    };
    // `serve` checks the run directory now, so a bad one stops it here and not at the first
    // program job; a one-shot leaves the state directory as it found it.
    if op.is_none() {
        let dir = cli.run_dir.clone().unwrap_or_else(|| state_dir.join("run"));
        if let Err(e) = zeta_ext::prepare_run_dir(&dir) {
            return fail(&e);
        }
        // A run directory whose absolute path holds a character outside `A-Za-z0-9/._+-`
        // makes every program block that declares `files` refuse to run there, naming the
        // path (a file body takes the run's paths as plain text, no escaping by format: a
        // newline breaks a line-based config, a quote breaks JSON). `serve` warns of it
        // once at startup, so the operator sees it before the first such job fails.
        if let Ok(run) = std::path::absolute(&dir)
            && let Some(c) = zeta_ext::body_path_problem(&run)
        {
            eprintln!(
                "zeta: warning: run directory {} holds {c:?}: handlers whose programs read \
                 files refuse to run in it (the path may hold only A-Z a-z 0-9 / . _ + -)",
                run.display()
            );
        }
    }
    // One backend serves `transcribe` jobs (a one-shot can start or attach one) and, with
    // `serve --listen`, `POST /stt`.
    let speech = match transport::speech_backend(&speech_args, &state_dir).await {
        Ok(s) => s,
        Err(e) => return fail(&e),
    };
    // A mutating one-shot that owns the state dir holds it while its stores open,
    // so no `serve` can start between a store's read of its index and its removal
    // of a file no record names; the guard goes once they are open. A read-only
    // one-shot takes nothing: it removes no orphan, since it does not hold the
    // lock, and two of them may run side by side. A one-shot beside a serve opens
    // the stores read-only, so it needs no lock either.
    let open_held = if serve_held.is_none() && owns_state_dir && mutates {
        match serve_lock::acquire(&state_dir) {
            Ok(l) => Some(l),
            Err(e) => return fail(&e),
        }
    } else {
        None
    };
    // Only `serve` (op `None`) resumes jobs; a one-shot never launches or fails them.
    let (node, remotes) = match node_setup::open(
        state_dir.clone(),
        &sources,
        source_positions,
        &plugins,
        op.is_none(),
        owns_state_dir,
        cli.ring_budget_mb,
        burst_policy,
        cli.bursts_dir.clone(),
        cli.modes_dir.clone(),
        cli.handlers_dir.clone(),
        cli.themes_dir.clone(),
        cli.sets_dir.clone(),
        cli.run_dir.clone(),
        speech.clone(),
        av_policy,
    )
    .await
    {
        Ok(n) => n,
        Err(e) => return fail(&e),
    };
    drop(open_held);
    node_setup::attach_acma(
        &node,
        &state_dir,
        cli.knowledge_acma.as_ref(),
        cli.registers_dir.as_deref(),
    )
    .await;
    let (jobs, others) = node.load_errors_by_origin();
    for name in jobs {
        eprintln!("zeta: warning: unreadable job record {name}");
    }
    for entry in others {
        eprintln!("zeta: warning: {entry}");
    }
    let code = match op {
        None => transport::serve(node, &serve_args, speech, secret.as_deref()).await,
        Some(mut op) => {
            if let Some(fill) = &beside
                && let Err(e) = fill.fill(&mut op, &node.job_list())
            {
                return print(serde_json::to_string_pretty(&e), 2);
            }
            if cli::wants_roles(&op)
                && let Ok(zeta_core::ops::OpResult::Sets(sets)) = node.apply(Op::SetList {}).await
            {
                cli::null_roles(&mut op, &sets);
            }
            one_shot(&node, op, then_tail, keep, plan.as_deref()).await
        }
    };
    // Remote nodes' `passthrough` jobs end with this process, not with the runtime.
    remotes.close().await;
    code
}

/// Apply `op` on the local node and print its result (or tail the job it starts).
async fn one_shot(
    node: &zeta_core::node::Node,
    op: Op,
    then_tail: Option<cli::ThenTail>,
    keep: bool,
    plan: Option<&str>,
) -> ExitCode {
    let starts_job = matches!(
        op,
        Op::JobStart { .. }
            | Op::JobAttach { .. }
            | Op::MixStart { .. }
            | Op::GraphStart { .. }
            | Op::BitsStart { .. }
    );
    if let Op::IqRead { selection } | Op::Classify { selection } = &op {
        wait_for_ring(node, selection).await;
    }
    let replays = matches!(op, Op::CaptureDecode { .. });
    match node.apply(op).await {
        Ok(zeta_core::ops::OpResult::Job(id)) if then_tail.is_some() => {
            let t = then_tail.expect("checked");
            then_tail_job(node, id, t, keep).await
        }
        Ok(zeta_core::ops::OpResult::Job(id)) if replays => replay_finished(node, id).await,
        Ok(mut r) => {
            cli::narrow_plans(&mut r, plan);
            // On stderr, so the answer on stdout stays one JSON document.
            if let Some(line) = cli::choice_line(&r) {
                eprintln!("{line}");
            }
            if starts_job {
                tokio::time::sleep(JOB_START_GRACE).await;
            }
            print(serde_json::to_string_pretty(&r), 0)
        }
        Err(e) => print(serde_json::to_string_pretty(&e), 2),
    }
}

/// A local `capture decode`: the node lives only as long as this process, so wait until
/// the replay `id` leaves `running` (at most its recording's length, the replay drain
/// bound and [`REPLAY_WAIT_MARGIN`]), then print its record as `job_list` answers one, the
/// note in its context saying what was decoded. Exit 2 unless it ended `stopped`.
async fn replay_finished(node: &zeta_core::node::Node, id: zeta_core::types::JobId) -> ExitCode {
    use zeta_core::job::JobState;
    let record = || node.job_list().into_iter().find(|r| r.id == id);
    let length = record().map_or(Duration::ZERO, |r| {
        let replay = &r.context["replay"];
        let at = |k: &str| replay[k].as_u64().unwrap_or(0);
        Duration::from_nanos(at("end_ns").saturating_sub(at("start_ns")))
    });
    let drain = Duration::from_millis(zeta_core::node::REPLAY_DRAIN_TIMEOUT_MS);
    let deadline = tokio::time::Instant::now() + length + drain + REPLAY_WAIT_MARGIN;
    while record().is_some_and(|r| r.state == JobState::Running)
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(REPLAY_POLL).await;
    }
    let Some(rec) = record() else {
        return fail(&format!("job {}: not listed", id.0));
    };
    let code = if rec.state == JobState::Stopped { 0 } else { 2 };
    print(
        serde_json::to_string_pretty(&zeta_core::ops::OpResult::Jobs(vec![rec])),
        code,
    )
}

/// `job start --then-tail`: report a job that is not running (before or
/// after the tail) as `[job_result, job_record]` with exit 2; otherwise tail
/// it, stop it unless `keep`, and print
/// `[job_result, frames_result, {"stopped": bool}]`. A job that ended during the tail
/// `stopped` with a verdict (`identify`) is a success too: the job its verdict names
/// (the proved mode's) is what is stopped unless `keep`.
async fn then_tail_job(
    node: &zeta_core::node::Node,
    id: zeta_core::types::JobId,
    t: cli::ThenTail,
    keep: bool,
) -> ExitCode {
    use zeta_core::job::JobState;
    let job = zeta_core::ops::OpResult::Job(id.clone());
    let not_running = || {
        node.job_list()
            .into_iter()
            .find(|r| r.id == id)
            .filter(|r| r.state != JobState::Running)
    };
    if let Some(rec) = not_running() {
        return print(serde_json::to_string_pretty(&(job, rec)), 2);
    }
    let tail = tail_job(node, &id, t).await;
    // A controller job (`identify`) that ended `stopped` with a verdict succeeded: what
    // is left to stop is the job its verdict names (a proof's), if any.
    let mut to_stop = Some(id.clone());
    if let Some(rec) = not_running() {
        match verdict_job(&rec) {
            Some(child) => to_stop = child,
            None => return print(serde_json::to_string_pretty(&(job, rec)), 2),
        }
    }
    let stopped = match (keep, to_stop) {
        (true, _) => Ok(false),
        (false, None) => Ok(true),
        (false, Some(j)) => node.apply(Op::JobStop { job: j }).await.map(|_| true),
    };
    // A proof that landed between the check and the stop left its job running.
    if !keep
        && let Some(Some(child)) = node
            .job_list()
            .into_iter()
            .find(|r| r.id == id)
            .and_then(|r| verdict_job(&r))
    {
        let _ = node.apply(Op::JobStop { job: child }).await;
    }
    match (tail, stopped) {
        (Ok(f), Ok(s)) => print(
            serde_json::to_string_pretty(&(job, f, serde_json::json!({"stopped": s}))),
            0,
        ),
        (Ok(f), Err(e)) => print(serde_json::to_string_pretty(&(job, f, e)), 2),
        (Err(e), Ok(s)) => print(
            serde_json::to_string_pretty(&(job, e, serde_json::json!({"stopped": s}))),
            2,
        ),
        (Err(e), Err(e2)) => print(serde_json::to_string_pretty(&(job, e, e2)), 2),
    }
}

/// For a job that ended `stopped` with a verdict in `job_context.identify`, the job the
/// verdict names (`Some(None)` when it names none: an unknown); `None` for any other
/// record.
fn verdict_job(rec: &zeta_core::job::JobRecord) -> Option<Option<zeta_core::types::JobId>> {
    let verdict = &rec.context["identify"]["verdict"];
    if rec.state != zeta_core::job::JobState::Stopped || !verdict.is_object() {
        return None;
    }
    Some(
        verdict["job"]
            .as_str()
            .map(|j| zeta_core::types::JobId(j.into())),
    )
}

/// `--then-tail`: wait up to `STREAM_WAIT` for the job's audio output (a
/// demodulator's; its `squelch` events are not what a tail is for), else its
/// decoder's event output ([`zeta_core::node::Node::job_decoder_events`]: the
/// downstream-most node's, never a demod's `squelch` events, whatever order the row
/// lists its nodes in; an edge between its stages never), then apply `StreamTail` to
/// it. A job whose graph has a `slicer` is tailed on the stream
/// `job_context.slicer.stream` names, waited for the same way.
async fn tail_job(
    node: &zeta_core::node::Node,
    job: &zeta_core::types::JobId,
    t: cli::ThenTail,
) -> Result<zeta_core::ops::OpResult, OpError> {
    let deadline = tokio::time::Instant::now() + STREAM_WAIT;
    // A chain with a slicer (`bits_start`) is tailed on its `bits` events, which the
    // slicer names in the job's context once it has sliced.
    let sliced = node
        .job_list()
        .into_iter()
        .find(|r| &r.id == job)
        .is_some_and(|r| {
            r.graph
                .nodes
                .iter()
                .any(|n| n.kind == zeta_core::ops::SLICER_STAGE)
        });
    let stream = loop {
        let found = if sliced {
            node.job_context(job)
                .and_then(|c| c["slicer"]["stream"].as_str().map(String::from))
                .map(zeta_core::types::StreamId)
        } else {
            node.job_audio_stream(job)
                .ok()
                .or_else(|| node.job_decoder_events(job))
        };
        if let Some(s) = found {
            break s;
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(OpError::Other {
                message: format!("job {} has no event or audio stream to tail", job.0),
            });
        }
        tokio::time::sleep(RING_POLL).await;
    };
    let op = Op::StreamTail {
        stream,
        max_frames: t.max_frames,
        timeout_ms: t.timeout_ms,
    };
    node.apply(op).await
}

/// Poll until the source's ring covers the selection's span end, or `RING_WAIT` passes
/// (then the op runs anyway and reports the normal ring error).
async fn wait_for_ring(node: &zeta_core::node::Node, sel: &zeta_core::types::Selection) {
    let deadline = tokio::time::Instant::now() + RING_WAIT;
    loop {
        let covered = node.ring(&sel.source).is_some_and(|r| {
            r.read()
                .unwrap()
                .latest()
                .is_some_and(|t| t.0 >= sel.span.end_ns.0)
        });
        if covered || tokio::time::Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep(RING_POLL).await;
    }
}

/// `ops tail`, `transcripts tail`: print the last `lines` lines of `<stem>.1` and
/// `<stem>` that `filter` keeps, oldest first.
fn tail_log(
    state_dir: &std::path::Path,
    stem: &str,
    lines: usize,
    filter: impl Fn(&str) -> bool,
) -> ExitCode {
    let mut all = Vec::new();
    for name in [format!("{stem}.1"), stem.to_owned()] {
        match std::fs::read_to_string(state_dir.join(&name)) {
            Ok(text) => all.extend(text.lines().filter(|l| filter(l)).map(str::to_owned)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return fail(&format!("{name}: {e}")),
        }
    }
    for line in &all[all.len().saturating_sub(lines)..] {
        println!("{line}");
    }
    ExitCode::SUCCESS
}

/// `handlers list`: load this machine's mode rows and handler files as a node would (the
/// programs looked up, never run) and print one line per handler of each mode, the row's own
/// first ([`handler_line`]). With `--node` the serving node's are listed instead
/// (`transport`).
async fn handlers_list(
    state_dir: &std::path::Path,
    modes_dir: Option<std::path::PathBuf>,
    handlers_dir: Option<std::path::PathBuf>,
    run_dir: Option<std::path::PathBuf>,
    plugins: &[sources::PluginSpec],
) -> ExitCode {
    let loaded =
        node_setup::load_modes(state_dir, run_dir, plugins, None, modes_dir, handlers_dir).await;
    let handle = match loaded {
        Ok((_, handle, _, _)) => handle,
        Err(e) => return fail(&e),
    };
    let modes = handle.get().unwrap_or_default();
    for m in modes.all() {
        // A mode listed without its handlers still has the row's own; a row with no
        // decoder of its own lists its handler files' only, as `modes_list` does.
        let handlers: Vec<_> = match m.handlers.is_empty() {
            true => m
                .handler(None)
                .filter(|_| m.has_decoder())
                .into_iter()
                .collect(),
            false => m.listed_handlers().cloned().collect(),
        };
        for h in handlers {
            let line = handler_line(&m.row.id.0, &h.id, h.state, &h.outputs, h.checked);
            println!("{line}");
        }
    }
    ExitCode::SUCCESS
}

/// One line of `handlers list`: `<mode> <handler id> <state> <outputs>`, the outputs
/// comma-separated (`-` for none), then `checked=<UNIX seconds>` when `zeta modes check`
/// passed it.
fn handler_line(
    mode: &str,
    id: &str,
    state: zeta_core::modes::ModeState,
    outputs: &[zeta_core::types::StreamKind],
    checked: Option<u64>,
) -> String {
    let outputs: Vec<String> = outputs
        .iter()
        .map(|k| word(serde_json::to_value(k)))
        .collect();
    let outputs = match outputs.is_empty() {
        true => "-".to_string(),
        false => outputs.join(","),
    };
    let state = word(serde_json::to_value(state));
    match checked {
        Some(at) => format!("{mode} {id} {state} {outputs} checked={at}"),
        None => format!("{mode} {id} {state} {outputs}"),
    }
}

/// A unit enum value as the operation set spells it (`ready`, `packet`), from its
/// `serde_json::to_value`.
fn word(v: serde_json::Result<serde_json::Value>) -> String {
    v.ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default()
}

/// Print serialised JSON on stdout and return `code`.
fn print(json: serde_json::Result<String>, code: u8) -> ExitCode {
    match json {
        Ok(s) => {
            println!("{s}");
            ExitCode::from(code)
        }
        Err(e) => fail(&format!("serialising output: {e}")),
    }
}

fn fail(msg: &str) -> ExitCode {
    eprintln!("zeta: {msg}");
    ExitCode::FAILURE
}
