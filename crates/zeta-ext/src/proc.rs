//! Everything process-shaped about running an external decoder program: finding it
//! (`PATH`, an absolute path, the `ZETA_HANDLER_<PROGRAM>` override: the lookup lives
//! in [`zeta_core::modes::handlers`], re-exported here, beside the probe that asks a
//! program its version), the cleared environment, its process group, reaping it, and
//! copying its stderr.
//!
//! **Process policy** (the plugin host's): spawned directly, never through a shell,
//! with a cleared environment ([`cleared_env`]); `kill_on_drop`; on Unix the leader of
//! its own process group ([`Group`]), `SIGKILL`ed whole when the run ends, so nothing a
//! wrapper script started outlives it; stderr copied to ours a line at a time, prefixed
//! `[<mode id>]`, at most [`LINE_MAX`] bytes per piece, the last [`STDERR_TAIL`] lines
//! kept for the failure reason.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStderr, Command};
use tokio::task::JoinHandle;

pub use zeta_core::modes::handlers::{find_handler, find_program, handler_vars};
pub use zeta_plugin::host::{Group, Signal, status_text};

/// Longest stderr or output line handled in one piece.
pub const LINE_MAX: usize = 4096;
/// How long the child has to exit once its input has closed.
pub const EXIT_GRACE: Duration = Duration::from_secs(5);
/// How long a stop asks a program with a `finish` block to finish before it is
/// killed: the shorter of the row's grace and this, so no stop is made longer by
/// the field.
pub const STOP_GRACE: Duration = Duration::from_secs(2);
/// How long a killed child has to be reaped.
pub const REAP: Duration = Duration::from_secs(5);
/// Stderr lines kept for error messages.
pub const STDERR_TAIL: usize = 8;

/// The environment a program gets: the plugin host's rule
/// ([`zeta_plugin::host::plugin_env`]: `PASS_ENV` as is, `ZETA_PLUGIN_ENV_<NAME>` as
/// `<NAME>`, `PYTHONUNBUFFERED=1`), then `extra`. Nothing else of ours, no
/// `ZETA_SECRET`, reaches it.
pub fn cleared_env(extra: &[(OsString, OsString)]) -> Vec<(OsString, OsString)> {
    let mut env = zeta_plugin::host::plugin_env(std::env::vars_os());
    env.extend(extra.iter().cloned());
    env
}

/// A child started with [`spawn`]: the process and its group.
pub struct Proc {
    pub child: Child,
    pub group: Group,
}

/// What [`spawn`] connects to the child.
pub struct Pipes {
    pub stdin: bool,
    pub stdout: bool,
}

/// Spawn `program` with `args` and the [`cleared_env`] plus `extra`: stdin and stdout
/// piped when `pipes` says so (else null), stderr always piped, `kill_on_drop`, its own
/// process group on Unix, and the working directory `dir` when one is given (the
/// spawning process's own when not).
pub fn spawn(
    program: &Path,
    args: &[String],
    extra: &[(OsString, OsString)],
    pipes: Pipes,
    dir: Option<&Path>,
) -> io::Result<Proc> {
    let pipe = |p: bool| if p { Stdio::piped() } else { Stdio::null() };
    let mut c = Command::new(program);
    c.args(args)
        .env_clear()
        .envs(cleared_env(extra))
        .stdin(pipe(pipes.stdin))
        .stdout(pipe(pipes.stdout))
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = dir {
        c.current_dir(dir);
    }
    #[cfg(unix)]
    c.process_group(0);
    let child = c.spawn()?;
    // The group id is the leader's pid (process_group(0)).
    let group = Group(child.id());
    Ok(Proc { child, group })
}

/// Aborts the task when dropped, so no path out of a run leaves it running.
pub struct AbortOnDrop<T>(pub JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Kill the child's group and the child if it is still running, and wait for it, at
/// most [`REAP`]. `name` prefixes the complaint when it is not reaped.
pub async fn reap(p: &mut Proc, name: &str) {
    // The group id is only sent to while the group itself is there: probing first
    // drops the id of a group already gone (a leader long reaped among them), so
    // the kills below and the drop reach nothing — an id freed can be another
    // run's, and a kill sent to it then would reach the wrong one.
    p.group.gone();
    p.group.kill();
    let _ = p.child.start_kill();
    if tokio::time::timeout(REAP, p.child.wait()).await.is_err() {
        eprintln!("[{name}] child not reaped within {} s", REAP.as_secs());
    }
}

/// Append bytes from `r` to `line` up to and including the next `\n`, or until `line`
/// holds `max` bytes. `Ok(true)` when a line (or a `max`-byte piece) is complete,
/// `Ok(false)` at end of input with whatever was left in `line`. Cancel-safe: progress
/// lives in `line`, and the only await is `fill_buf`.
pub async fn read_line<R: AsyncBufRead + Unpin + ?Sized>(
    r: &mut R,
    line: &mut Vec<u8>,
    max: usize,
) -> io::Result<bool> {
    loop {
        let buf = r.fill_buf().await?;
        if buf.is_empty() {
            return Ok(false);
        }
        let (take, end) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (i + 1, true),
            None => (buf.len(), false),
        };
        let room = max.saturating_sub(line.len());
        let (take, end) = if take >= room {
            (room, true)
        } else {
            (take, end)
        };
        line.extend_from_slice(&buf[..take]);
        r.consume(take);
        if end {
            return Ok(true);
        }
    }
}

/// The last stderr lines of a child, shared with its [`copy_stderr`].
pub type Tail = Arc<Mutex<VecDeque<String>>>;

/// Copy the child's stderr to ours, each line prefixed `[<prefix>] `, keeping the last
/// [`STDERR_TAIL`] lines in `tail`. Ends at EOF, when the child exits.
pub async fn copy_stderr(prefix: String, stderr: ChildStderr, tail: Tail) {
    let mut r = BufReader::new(stderr);
    let mut line = Vec::new();
    loop {
        let more = matches!(read_line(&mut r, &mut line, LINE_MAX).await, Ok(true));
        if !line.is_empty() {
            let text = String::from_utf8_lossy(&line).trim_end().to_owned();
            eprintln!("[{prefix}] {text}");
            let mut t = lock(&tail);
            if t.len() == STDERR_TAIL {
                t.pop_front();
            }
            t.push_back(text);
            line.clear();
        }
        if !more {
            break;
        }
    }
}

/// The kept stderr lines joined by `; `, or `no output on stderr`.
pub fn tail_text(tail: &Mutex<VecDeque<String>>) -> String {
    let t = lock(tail);
    if t.is_empty() {
        "no output on stderr".into()
    } else {
        // A program's log may colour its lines (SatDump's does): the tail is plain
        // text, with no escape sequence and no other control character, for a
        // failure read by a page, a log or a model.
        t.iter()
            .map(|line| plain(line))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// `line` with its control characters, and the ANSI escape sequences they introduce,
/// removed.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // A CSI sequence (`ESC [`, parameters, a final byte in `@..=~`); anything
            // else after the escape is dropped with it.
            if chars.peek() == Some(&'[') {
                chars.next();
                for d in chars.by_ref() {
                    if ('@'..='~').contains(&d) {
                        break;
                    }
                }
            }
            continue;
        }
        if !c.is_control() {
            out.push(c);
        }
    }
    out
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// `/proc/<pid>/stat`'s clock ticks a second (`USER_HZ`, 100 on Linux whatever the
/// kernel's own tick).
pub const USER_HZ: u64 = 100;
/// The most processes [`tree_cpu_ticks`] counts under one: a wrapper and its program are a
/// few.
const TREE_MAX: usize = 64;

/// One process's user and system time, its own and that of the children it has reaped, in
/// clock ticks, from `/proc/<pid>/stat`.
fn own_ticks(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut f = stat.get(stat.rfind(')')? + 1..)?.split_whitespace();
    // After the name: state is field 3; utime, stime, cutime and cstime 14 to 17.
    let mut sum = 0u64;
    for n in [11, 0, 0, 0] {
        sum += f.nth(n)?.parse::<u64>().unwrap_or(0);
    }
    Some(sum)
}

/// The children of `pid`, from `/proc/<pid>/task/*/children`.
fn children(pid: u32) -> Vec<u32> {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return Vec::new();
    };
    tasks
        .flatten()
        .filter_map(|t| std::fs::read_to_string(t.path().join("children")).ok())
        .flat_map(|text| {
            text.split_whitespace()
                .filter_map(|n| n.parse().ok())
                .collect::<Vec<u32>>()
        })
        .collect()
}

/// The CPU time of `pid` and every process under it, in clock ticks ([`USER_HZ`] a
/// second): a program run through a wrapper (`nice`, a shell, a stand-in) is counted whole.
/// Each process's own time and its reaped children's, so the sum does not fall when one
/// under it ends. `None` when `pid` is gone. Where the kernel lists no children
/// (`CONFIG_PROC_CHILDREN` off), the process's own time alone.
pub fn tree_cpu_ticks(pid: u32) -> Option<u64> {
    let mut total = own_ticks(pid)?;
    let mut todo = children(pid);
    let mut seen = 1;
    while let Some(child) = todo.pop() {
        if seen >= TREE_MAX {
            break;
        }
        seen += 1;
        if let Some(t) = own_ticks(child) {
            total += t;
            todo.extend(children(child));
        }
    }
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_counts_the_cpu_of_what_runs_under_it() {
        // A shell that keeps a busy child: the shell itself burns nothing.
        let mut child = std::process::Command::new("sh")
            .args(["-c", "sh -c 'while :; do :; done' & wait"])
            .spawn()
            .unwrap();
        let pid = child.id();
        std::thread::sleep(Duration::from_millis(1500));
        let tree = tree_cpu_ticks(pid).unwrap();
        let own = own_ticks(pid).unwrap();
        for busy in children(pid) {
            let _ = std::process::Command::new("kill")
                .arg(busy.to_string())
                .status();
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(tree >= 50, "the busy child's time is counted: {tree} ticks");
        assert!(own < tree / 4, "the shell's own: {own}, the tree's: {tree}");
        assert_eq!(tree_cpu_ticks(u32::MAX), None);
    }

    #[test]
    fn cleared_env_passes_only_the_listed_names() {
        let env = cleared_env(&[("EXTRA".into(), "1".into())]);
        let keys: Vec<String> = env
            .iter()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        for k in &keys {
            assert!(
                zeta_plugin::host::PASS_ENV.contains(&k.as_str())
                    || k == "PYTHONUNBUFFERED"
                    || k == "EXTRA"
                    || std::env::var_os(format!("ZETA_PLUGIN_ENV_{k}")).is_some(),
                "{k} passed through"
            );
        }
        assert!(keys.iter().any(|k| k == "PYTHONUNBUFFERED"));
        assert_eq!(keys.last().map(String::as_str), Some("EXTRA"));
    }
}
