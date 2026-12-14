//! What every external program the node starts gets: a cleared environment with only
//! [`PASS_ENV`] and the operator's `ZETA_PLUGIN_ENV_<NAME>` variables (so the node's
//! credentials, `ZETA_SECRET` among them, never reach it), and on Unix a process group of
//! its own, `SIGKILL`ed whole ([`Group`]) so nothing it started outlives it. A plugin
//! (`zeta-plugin`, which re-exports these), an external decoder (`zeta-ext`) and a handler
//! program's version probe ([`crate::modes::handlers::probe_version`]) all start theirs
//! so.

/// Host variables passed through to a child program unchanged, when set.
pub const PASS_ENV: [&str; 7] = [
    "PATH",
    "HOME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "PYTHONPATH",
];
/// Host variables `ZETA_PLUGIN_ENV_<NAME>` reach the child program as `<NAME>`.
pub const PLUGIN_ENV_PREFIX: &str = "ZETA_PLUGIN_ENV_";

/// The environment a child program gets from the host's `vars`: [`PASS_ENV`] as is,
/// `ZETA_PLUGIN_ENV_<NAME>` as `<NAME>`, and `PYTHONUNBUFFERED=1` (so a Python plugin's
/// frames are not held in its stdout buffer). Nothing else.
pub fn plugin_env(
    vars: impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    let mut env: Vec<_> = vars
        .filter_map(|(k, v)| {
            let name = k.to_str()?;
            if PASS_ENV.contains(&name) {
                Some((k, v))
            } else {
                let rest = name.strip_prefix(PLUGIN_ENV_PREFIX)?;
                (!rest.is_empty()).then(|| (rest.into(), v))
            }
        })
        .collect();
    env.push(("PYTHONUNBUFFERED".into(), "1".into()));
    env
}

/// A child program's process group (it was started as its leader, `process_group(0)`);
/// `SIGKILL`ed whole when dropped, so nothing the program started outlives the run or
/// probe that spawned it. `None` if the program had exited before its id was read.
pub struct Group(pub Option<u32>);

/// The signal a program is asked to finish with (`term` or `int`): SIGTERM or SIGINT,
/// the two a program that finalises its files takes (see [`Group::signal`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Signal {
    /// SIGTERM: the usual ask.
    Term,
    /// SIGINT: a program that takes Ctrl-C's signal instead.
    Int,
}

impl Signal {
    /// The signal's name in a row's `finish` block: `term` or `int`.
    pub fn parse(name: &str) -> Option<Signal> {
        match name {
            "term" => Some(Signal::Term),
            "int" => Some(Signal::Int),
            _ => None,
        }
    }
}

#[cfg(unix)]
mod sys {
    use super::Signal;

    // `killpg(2)`, declared here rather than taking a `libc` dependency for one call.
    unsafe extern "C" {
        fn killpg(pgrp: i32, sig: i32) -> i32;
    }

    /// `SIGKILL` is 9 on every Unix.
    pub(super) const SIGKILL: i32 = 9;

    /// The number `sig` is on Unix: SIGTERM or SIGINT.
    fn num(sig: Signal) -> i32 {
        match sig {
            Signal::Term => 15,
            Signal::Int => 2,
        }
    }

    /// Ask every process in group `pgrp` to finish with `sig`; a group already gone
    /// is not an error. A pid fits i32; 0 or less would mean "my own group" or
    /// "everything".
    pub(super) fn signal(pgrp: u32, sig: Signal) {
        if let Ok(g) = i32::try_from(pgrp)
            && g > 1
        {
            // SAFETY: killpg takes two integers and touches no memory of ours.
            unsafe {
                killpg(g, num(sig));
            }
        }
    }

    /// `SIGKILL` every process in group `pgrp`; a group already gone is not an
    /// error. A pid fits i32; 0 or less would mean "my own group" or "everything".
    pub(super) fn kill_group(pgrp: u32) {
        if let Ok(g) = i32::try_from(pgrp)
            && g > 1
        {
            // SAFETY: killpg takes two integers and touches no memory of ours.
            unsafe {
                killpg(g, SIGKILL);
            }
        }
    }

    /// ESRCH: the group has no member left. The number is the same on every Unix.
    const ESRCH: i32 = 3;

    /// Whether any process is left in group `pgrp`: `killpg(pgrp, 0)` probes (the
    /// null signal asks only after the group). A group that has members but is not
    /// ours (`EPERM`) still counts as having them.
    pub(super) fn group_alive(pgrp: u32) -> bool {
        if let Ok(g) = i32::try_from(pgrp)
            && g > 1
        {
            // SAFETY: killpg takes two integers and touches no memory of ours.
            let gone = unsafe { killpg(g, 0) } == -1
                && std::io::Error::last_os_error().raw_os_error() == Some(ESRCH);
            !gone
        } else {
            true
        }
    }
}

impl Group {
    /// `SIGKILL` the whole group (nothing when its id was never read).
    pub fn kill(&self) {
        #[cfg(unix)]
        if let Some(g) = self.0 {
            sys::kill_group(g);
        }
    }

    /// Ask the whole group to finish with `sig` (nothing when its id was never read):
    /// the group is signalled, not just the leader, so a program started through a
    /// launcher, or one with children, is reached whichever process is the leader.
    pub fn signal(&self, sig: Signal) {
        #[cfg(unix)]
        if let Some(g) = self.0 {
            sys::signal(g, sig);
        }
    }

    /// Whether no process of the group is left, as `killpg(2)` probing says: a
    /// group whose id was never read answers with the only answer it has. When the
    /// group is gone the id is dropped too, so the later kills and the drop signal
    /// nothing — a group left otherwise (a leader reaped while its straggler ran,
    /// say) can have its id given to another run's program, and a kill sent to it
    /// then would reach the wrong one.
    pub fn gone(&mut self) -> bool {
        #[cfg(unix)]
        if let Some(g) = self.0
            && sys::group_alive(g)
        {
            return false;
        }
        self.0 = None;
        true
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A group is gone once its process is dead and reaped, and gone drops the id:
    /// a freed group id can be another run's, so nothing may be sent to it.
    #[test]
    #[cfg(unix)]
    fn a_dead_group_is_gone_and_no_longer_signalled() {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .unwrap();
        let mut group = Group(Some(child.id()));
        assert!(!group.gone(), "the group of a running program");
        child.kill().unwrap();
        let _ = child.wait().unwrap();
        assert!(group.gone(), "the group of a dead one");
        assert_eq!(group.0, None, "the id is dropped");
        // The later kills signal nothing.
        group.kill();
        group.signal(Signal::Term);
    }

    /// Only the listed names, the `ZETA_PLUGIN_ENV_` ones renamed, and
    /// `PYTHONUNBUFFERED`: never a credential.
    #[test]
    fn plugin_env_passes_only_the_listed_names() {
        let vars = [
            ("PATH", "/bin"),
            ("ZETA_SECRET", "s"),
            ("ZETA_LLM_KEY", "k"),
            ("ZETA_PLUGIN_ENV_TOKEN", "t"),
            ("ZETA_PLUGIN_ENV_", "x"),
            ("HOME", "/h"),
        ]
        .map(|(k, v)| (k.into(), v.into()));
        let env = plugin_env(vars.into_iter());
        let got: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| {
                let s = |o: &std::ffi::OsString| o.to_string_lossy().into_owned();
                (s(k), s(v))
            })
            .collect();
        let want = [
            ("PATH", "/bin"),
            ("TOKEN", "t"),
            ("HOME", "/h"),
            ("PYTHONUNBUFFERED", "1"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()));
        assert_eq!(got, want);
    }
}
