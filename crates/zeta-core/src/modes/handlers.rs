//! Finding a row's programs (a program row's own, a graph row's helper programs) and a
//! handler file's program on this host: `PATH`, an absolute path, or the
//! `ZETA_HANDLER_<PROGRAM>` override. One lookup, shared by the startup probe, the
//! external-program stage and any stage of a graph row that runs a helper program. The
//! lookup never runs the program. A block naming the least version its program must
//! report ([`VersionProbe`]) has the probe run the program found, once, to ask it
//! ([`probe_version`]); a start's probe and a `modes_reload` also ask each row's program
//! found its version text for the report ([`version_text`]).

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use super::{Decoder, Install, ModeRegistry, ModeRow, ModeState, VersionProbe};

/// How long a version probe waits for the program's answer before it stops it.
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(2);

/// The most bytes a version probe reads of the program's stdout, and of its stderr.
pub const VERSION_READ_CAP: usize = 4096;

/// A program as a probe found it: its path, size and modified time. A carried probe of
/// a block with a version floor is kept only while the program found now has the same
/// ([`ModeRegistry::carry_programs`]), so installing another and reloading the modes
/// is enough to probe it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramStamp {
    pub path: PathBuf,
    pub len: u64,
    pub modified: Option<SystemTime>,
}

impl ProgramStamp {
    /// `path`'s stamp; `None` when it cannot be read.
    pub fn of(path: &Path) -> Option<ProgramStamp> {
        let m = std::fs::metadata(path).ok()?;
        Some(ProgramStamp {
            path: path.to_path_buf(),
            len: m.len(),
            modified: m.modified().ok(),
        })
    }

    /// The stamp of the program [`find_handler`] finds for `programs` now; `None` when
    /// none is found.
    pub fn found(programs: &[String]) -> Option<ProgramStamp> {
        find_handler(programs).and_then(|p| ProgramStamp::of(&p))
    }
}

/// What probing one program list found: the program to run (`None` when it is missing
/// or refused), why it is not ready (`None` when it is), the version it reported (with a
/// version block) and the program's stamp (`None` when missing).
struct Probed {
    program: Option<PathBuf>,
    reason: Option<String>,
    version: Option<String>,
    stamp: Option<ProgramStamp>,
    line: String,
}

/// The words of the reason when a launcher's shell is missing: the block's program is
/// found, but its launcher (the file `launch` names: a script the node runs in place
/// of the program) cannot run without a shell on the host.
pub const SHELL_MISSING: &str = "sh: missing (a launcher's shell)";

/// The shell a block's launcher runs through, as [`find_handler`] looks it up.
fn launcher_shell() -> Option<PathBuf> {
    find_handler(&[String::from("sh")])
}

/// Probe `programs` for `served` (the mode ids that need it, for the report): look it up
/// and, with `version`, ask the program found its version ([`check_version`]). `named`
/// is what the found line adds after the path (`handler <id>`, or nothing), `launch`
/// whether the block's program runs through a launcher, whose shell (`sh`) must be on
/// the host too: the block is unavailable with [`SHELL_MISSING`] when it is not.
fn probe_one(
    programs: &[String],
    install: &Install,
    version: Option<&VersionProbe>,
    served: &[String],
    named: Option<&str>,
    launch: bool,
) -> Probed {
    let first = programs.first().cloned().unwrap_or_default();
    let modes = served.join(", ");
    let Some(path) = find_handler(programs) else {
        let hint = install.hint().map(|h| format!("{h}; ")).unwrap_or_default();
        let reason = format!("{first}: missing ({hint}{}) — modes: {modes}", install.url);
        return Probed {
            program: None,
            line: format!("zeta: handlers: {reason}"),
            reason: Some(reason),
            version: None,
            stamp: None,
        };
    };
    if launch && launcher_shell().is_none() {
        let reason = format!("{SHELL_MISSING} — modes: {modes}");
        return Probed {
            program: None,
            line: format!("zeta: handlers: {reason}"),
            reason: Some(reason),
            version: None,
            stamp: None,
        };
    }
    let stamp = ProgramStamp::of(&path);
    let read = match version {
        None => None,
        Some(v) => match check_version(&first, &path, v, install) {
            Ok(read) => Some(read),
            Err(why) => {
                let reason = format!("{why} — modes: {modes}");
                return Probed {
                    program: None,
                    line: format!("zeta: handlers: {reason}"),
                    reason: Some(reason),
                    version: None,
                    stamp,
                };
            }
        },
    };
    let said: Vec<String> = named
        .map(String::from)
        .into_iter()
        .chain(read.as_ref().map(|v| format!("version {v}")))
        .collect();
    let said = match said.is_empty() {
        true => String::new(),
        false => format!(" ({})", said.join(", ")),
    };
    Probed {
        line: format!("zeta: handlers: {first}: found {}{said}", path.display()),
        program: Some(path),
        reason: None,
        version: read,
        stamp,
    }
}

/// Look up the program of each ready handler file whose handlers are not probed yet
/// (`ready` with no program: as loaded, and not carried over a reload by
/// [`ModeRegistry::carry_programs`]), one probe per file, and record it in every such
/// handler ([`ModeRegistry::set_handler_program`], [`ModeRegistry::set_version_read`]):
/// found, they are ready with its path; missing, unavailable with the report line as
/// their reason. A file without a `version` block runs nothing. With one, the program
/// found is run once to ask its version ([`check_version`]): one too old, or one whose
/// version cannot be read, makes them unavailable with that reason. Returns one line per
/// file looked up: `zeta: handlers: <programs[0]>: found <path> (handler <id>)` (`,
/// version <v>` added with a block), or `zeta: handlers: <reason>`, the reason being
/// `<programs[0]>: missing (<hint>; <url>) — modes: <ids>` as for a row's program (the
/// hint left out, with its `; `, when the file names no script or package), or the
/// version's reason then ` — modes: <ids>`. An entry naming a least version of its own,
/// above the file's (`version.min`), is held to it with the version that one run read:
/// under it, that entry is unavailable with `<programs[0]> <v> is older than <min> (<hint>;
/// <url>) — modes: <ids>`, one line more, and the file's other entries are as the run
/// found them.
pub fn probe_handler_files(modes: &mut ModeRegistry) -> Vec<String> {
    let files: Vec<_> = modes
        .handler_files()
        .iter()
        .filter_map(|f| f.handler.as_ref())
        .map(|h| {
            let (id, programs, install) = (h.id.clone(), h.programs.clone(), h.install.clone());
            // The modes whose entries run the program through a launcher: their shell
            // (`sh`) is probed with the program, the others' not.
            let launched: Vec<String> = h
                .modes
                .iter()
                .filter(|(_, e)| e.block.launch.is_some())
                .map(|(m, _)| m.clone())
                .collect();
            // The entries holding the program to a least version of their own, above
            // the file's: the file's probe reads the version once, and each is held to
            // its own floor after it.
            let floors: Vec<(String, String)> = h
                .modes
                .iter()
                .filter(|(_, e)| e.version.is_some())
                .filter_map(|(m, e)| Some((m.clone(), e.version(h)?.min)))
                .filter(|(_, min)| h.version.as_ref().is_some_and(|v| *min != v.min))
                .collect();
            (id, programs, install, h.version.clone(), launched, floors)
        })
        .collect();
    let mut lines = Vec::new();
    for (id, programs, install, version, launched, floors) in files {
        let unprobed = |h: &super::ModeHandler| {
            h.id == id && h.state == ModeState::Ready && h.program.is_none()
        };
        let served: Vec<String> = modes
            .all()
            .iter()
            .filter(|m| m.handlers.iter().skip(1).any(unprobed))
            .map(|m| m.row.id.0.clone())
            .collect();
        if served.is_empty() {
            continue;
        }
        let named = format!("handler {id}");
        // The entries that launch and those that do not are probed apart: only the
        // former need a shell on the host.
        let (launching, plain): (Vec<String>, Vec<String>) =
            served.into_iter().partition(|m| launched.contains(m));
        for (served, launch) in [(launching, true), (plain, false)] {
            if served.is_empty() {
                continue;
            }
            let p = probe_one(
                &programs,
                &install,
                version.as_ref(),
                &served,
                Some(&named),
                launch,
            );
            lines.push(p.line);
            // The served entries whose own floor the version read is under, by floor.
            let mut older: Vec<(String, Vec<String>)> = Vec::new();
            if let Some(read) = &p.version {
                for (mode, min) in floors.iter().filter(|(m, _)| served.contains(m)) {
                    if version_at_least(read, min) {
                        continue;
                    }
                    match older.iter_mut().find(|(m, _)| m == min) {
                        Some((_, ids)) => ids.push(mode.clone()),
                        None => older.push((min.clone(), vec![mode.clone()])),
                    }
                }
            }
            let first = programs.first().cloned().unwrap_or_default();
            for (min, ids) in &older {
                let why = older_than(&first, p.version.as_deref().unwrap_or(""), min, &install);
                let reason = format!("{why} — modes: {}", ids.join(", "));
                lines.push(format!("zeta: handlers: {reason}"));
                for mode in ids {
                    modes.set_handler_program(mode, &id, None, Some(reason.clone()));
                    modes.set_version_read(mode, &id, None, p.stamp.clone());
                }
            }
            for mode in &served {
                if older.iter().any(|(_, ids)| ids.contains(mode)) {
                    continue;
                }
                modes.set_handler_program(mode, &id, p.program.clone(), p.reason.clone());
                modes.set_version_read(mode, &id, p.version.clone(), p.stamp.clone());
            }
        }
    }
    lines
}

/// What a row loses without an optional handler, in its `missing` line and the handler
/// report: the optional handlers are the voice rows' vocoders.
const OPTIONAL_LOSS: &str = "voice silent";

/// One distinct `programs` list the rows name: where to get it, and the rows that need
/// it and those that run without it. `launch` marks the lists whose block runs its
/// program through a launcher, so the shell it needs (`sh`) is probed too.
struct HandlerGroup {
    programs: Vec<String>,
    install: Install,
    required: Vec<String>,
    optional: Vec<String>,
    launch: bool,
}

/// What the lookup found for one list: its path, or the lines a missing one gives (the
/// unavailable rows' reason, the optional rows' `missing` line).
enum Found {
    Path(PathBuf),
    Missing { reason: String, line: String },
}

/// The probe a start runs, and a `modes_reload`. Find the handlers of every row that is
/// not broken and needs programs on the host (a program row's program, a graph row's
/// `handlers`: [`Decoder::handler_blocks`]), one
/// lookup per distinct `programs` list (rows in id order), and record each row in `modes`
/// ([`ModeRegistry::set_program`], then [`ModeRegistry::set_missing`]): every required
/// handler found, the row is ready with its first handler's path (`None` when that one is
/// optional and missing); a required one missing, it is unavailable with that list's
/// report line as its reason. Each optional handler missing adds `<programs[0]>: missing
/// (<hint>; <url>) — voice silent` to the row's `missing`. The lookup honours
/// `ZETA_HANDLER_<PROGRAM>` (and `ZETA_DUMP1090` for dump1090), an override naming no
/// executable file being missing.
///
/// Returns the handler report, one line per list (spec 5.3): `zeta: handlers:
/// <programs[0]>: found <path> (<version>)` (the program's [`version_text`], `version
/// unknown` when it gives none), or when it is missing `zeta: handlers: <programs[0]>: missing (<hint>;
/// <url>) — modes: <ids>` for the rows that need it and `zeta: handlers: <programs[0]>:
/// missing (<hint>; <url>) — voice silent: <ids>` for those that run without it. The hint
/// is [`Install::hint`], left out (with its `; `) when the row names neither. A program row
/// whose block names a least version (`decoder.version`) is not among them: it is probed
/// on its own ([`probe_row_versions`]). Then each handler file's program, one line per
/// file ([`probe_handler_files`]). Both of those take only what is not probed yet.
///
/// It runs programs (the version text, a version floor): call it off an async runtime's
/// workers.
pub fn probe_programs(modes: &mut ModeRegistry) -> Vec<String> {
    let mut groups: Vec<HandlerGroup> = Vec::new();
    // Each row with its lists in order (as indices into `groups`), and whether it runs
    // without each.
    let mut rows: Vec<(String, Vec<(usize, bool)>)> = Vec::new();
    for m in modes.all().iter().filter(|m| m.state != ModeState::Broken) {
        let blocks = m.row.handler_blocks();
        if blocks.is_empty() || row_version(&m.row).is_some() {
            continue;
        }
        let id = m.row.id.0.clone();
        let mut lists = Vec::new();
        for b in &blocks {
            let i = match groups
                .iter()
                .position(|g| g.programs == b.programs && g.launch == b.launch)
            {
                Some(i) => i,
                None => {
                    groups.push(HandlerGroup {
                        programs: b.programs.to_vec(),
                        install: b.install.clone(),
                        required: vec![],
                        optional: vec![],
                        launch: b.launch,
                    });
                    groups.len() - 1
                }
            };
            lists.push((i, b.optional));
            let g = &mut groups[i];
            let ids = match b.optional {
                true => &mut g.optional,
                false => &mut g.required,
            };
            if !ids.contains(&id) {
                ids.push(id.clone());
            }
        }
        rows.push((id, lists));
    }
    let mut lines = Vec::new();
    // Each list's answer, in `groups`' order.
    let mut found: Vec<Found> = Vec::new();
    for g in groups {
        let first = g.programs.first().cloned().unwrap_or_default();
        let answer = match find_handler(&g.programs) {
            Some(path) => {
                // A launcher's shell is probed with the program: with none on the host,
                // the block cannot run, and the program is not asked its version.
                if g.launch && launcher_shell().is_none() {
                    let reason = format!("{SHELL_MISSING} — modes: {}", g.required.join(", "));
                    lines.push(format!("zeta: handlers: {reason}"));
                    let line = format!("{SHELL_MISSING} — {OPTIONAL_LOSS}");
                    if !g.optional.is_empty() {
                        lines.push(format!("zeta: handlers: {line}: {}", g.optional.join(", ")));
                    }
                    Found::Missing { reason, line }
                } else {
                    let version = version_text(&path);
                    let version = match version.is_empty() {
                        true => "version unknown".to_string(),
                        false => version,
                    };
                    lines.push(format!(
                        "zeta: handlers: {first}: found {} ({version})",
                        path.display()
                    ));
                    Found::Path(path)
                }
            }
            None => {
                let hint = g
                    .install
                    .hint()
                    .map(|h| format!("{h}; "))
                    .unwrap_or_default();
                let what = format!("{first}: missing ({hint}{})", g.install.url);
                let reason = format!("{what} — modes: {}", g.required.join(", "));
                let line = format!("{what} — {OPTIONAL_LOSS}");
                if !g.required.is_empty() {
                    lines.push(format!("zeta: handlers: {reason}"));
                }
                if !g.optional.is_empty() {
                    lines.push(format!("zeta: handlers: {line}: {}", g.optional.join(", ")));
                }
                Found::Missing { reason, line }
            }
        };
        found.push(answer);
    }
    for (id, lists) in rows {
        let answers: Vec<(&Found, bool)> = lists.iter().map(|&(i, o)| (&found[i], o)).collect();
        let reason = answers.iter().find_map(|(a, optional)| match a {
            Found::Missing { reason, .. } if !optional => Some(reason.clone()),
            _ => None,
        });
        let first = match (reason.is_none(), answers.first()) {
            (true, Some((Found::Path(p), _))) => Some(p.clone()),
            _ => None,
        };
        modes.set_program(&id, first, reason);
        for (a, optional) in answers {
            if let (Found::Missing { line, .. }, true) = (a, optional) {
                modes.set_missing(&id, line.clone());
            }
        }
    }
    lines.extend(probe_row_versions(modes));
    lines.extend(probe_handler_files(modes));
    lines
}

/// The version block of `row`'s own program: a program row's `decoder.version`; `None`
/// for any other row, and a program row without one.
pub fn row_version(row: &ModeRow) -> Option<&VersionProbe> {
    match &row.decoder {
        Some(Decoder::Program(p)) => p.version.as_ref(),
        _ => None,
    }
}

/// Probe each program row with a `version` block not probed yet (`ready` with no
/// program: as loaded, and not carried over a reload), one row at a time, as
/// [`probe_handler_files`] probes a file's program, and record it
/// ([`ModeRegistry::set_program`], [`ModeRegistry::set_version_read`]). The other rows'
/// programs are the CLI's startup probe's (they are looked up, not run, here: never).
/// Returns one line per row probed: `zeta: handlers: <programs[0]>: found <path>
/// (version <v>)`, or `zeta: handlers: <reason>` (` — modes: <id>` ending it).
pub fn probe_row_versions(modes: &mut ModeRegistry) -> Vec<String> {
    let rows: Vec<_> = modes
        .all()
        .iter()
        .filter(|m| m.state == ModeState::Ready && m.program.is_none())
        .filter_map(|m| {
            let Some(Decoder::Program(p)) = &m.row.decoder else {
                return None;
            };
            let v = p.version.clone()?;
            Some((
                m.row.id.0.clone(),
                m.own_handler().to_string(),
                p.clone(),
                v,
            ))
        })
        .collect();
    let mut lines = Vec::new();
    for (id, own, block, v) in rows {
        let p = probe_one(
            &block.programs,
            &block.install,
            Some(&v),
            std::slice::from_ref(&id),
            None,
            block.launch.is_some(),
        );
        lines.push(p.line);
        modes.set_program(&id, p.program, p.reason);
        modes.set_version_read(&id, &own, p.version, p.stamp);
    }
    lines
}

/// The words of [`check_version`]'s reason when the program's version could not be read:
/// a failure that may pass (no answer at a loaded start), so a reload probes again
/// ([`super::ModeRegistry::carry_programs`]) rather than carry it.
pub const VERSION_UNREAD: &str = "its version could not be read";

/// Ask the program at `path` its version (`v`) and hold it to `v.min`: `Ok(<version
/// read>)` at or over it, else the reason for people: `<name> <version> is older than
/// <min> (<hint>; <url>)` (the hint left out, with its `; `, when `install` names no
/// script or package), or `<name>: its version could not be read (<what happened>)`.
/// `name` is the block's `programs[0]`, as the found and missing lines name it, whatever
/// path (an override's, say) the program was found at.
pub fn check_version(
    name: &str,
    path: &Path,
    v: &VersionProbe,
    install: &Install,
) -> Result<String, String> {
    let unread = |what: String| format!("{name}: {VERSION_UNREAD} ({what})");
    let read = probe_version(path, v).map_err(unread)?;
    if dotted_numbers(&read).is_none() {
        return Err(unread(format!("it reported {read:?}, not dotted numbers")));
    }
    if !version_at_least(&read, &v.min) {
        return Err(older_than(name, &read, &v.min, install));
    }
    Ok(read)
}

/// The reason a program's version `read` is under `min`: `<name> <read> is older than
/// <min> (<hint>; <url>)`, the hint left out, with its `; `, when `install` names no
/// script or package.
fn older_than(name: &str, read: &str, min: &str, install: &Install) -> String {
    let hint = install.hint().map(|h| format!("{h}; ")).unwrap_or_default();
    format!("{name} {read} is older than {min} ({hint}{})", install.url)
}

/// How far a reader of a probed program's pipe got.
const READING: u8 = 0;
const AT_END: u8 = 1;
const AT_CAP: u8 = 2;
/// At the cap, then read on to the pipe's end with nothing kept.
const DRAINED: u8 = 3;

/// Run `program` once with `v.args` (no shell, stdin closed, the cleared environment of
/// [`crate::child::plugin_env`], its own process group) and read its version: the
/// first group of `v.pattern`'s first match in its stdout, else its stderr. At most
/// [`VERSION_READ_CAP`] bytes of each are read: a program that writes more is stopped
/// there and only what was read is matched. `Err` says what happened: it could not be
/// run, gave no answer within [`VERSION_TIMEOUT`] (it is then killed), exited with a
/// status other than `v.exit` (0 unless the block names one) or by a signal, printed
/// nothing, or printed nothing the pattern matches. A block that names `exit` is held
/// to it whatever the program prints: its output past the cap is read and dropped, so
/// it can end, and one that does not end in time gave no answer.
pub fn probe_version(program: &Path, v: &VersionProbe) -> Result<String, String> {
    probe_version_within(program, v, VERSION_TIMEOUT)
}

fn probe_version_within(
    program: &Path,
    v: &VersionProbe,
    timeout: Duration,
) -> Result<String, String> {
    let re = regex::Regex::new(&v.pattern)
        .map_err(|e| format!("its match is not a regular expression: {e}"))?;
    let ran = run_capped(program, &v.args, timeout, v.exit.is_some())?;
    // Stopped at the cap, with no `exit` named: what it read is all there is, and how it
    // ended says nothing. With `exit` named it was not stopped there, and must have ended.
    if !ran.cut || v.exit.is_some() {
        let Some(status) = ran.status else {
            return Err(format!("no answer within {} s", timeout.as_secs_f64()));
        };
        if status.code() != Some(i32::from(v.exit.unwrap_or(0))) {
            return Err(exit_text(status));
        }
    }
    if let Some(version) = ran
        .texts
        .iter()
        .find_map(|t| Some(re.captures(t)?.get(1)?.as_str().to_string()))
    {
        return Ok(version);
    }
    Err(
        match (ran.cut, ran.texts.iter().all(|t| t.trim().is_empty())) {
            (true, _) => format!(
                "nothing in the first {VERSION_READ_CAP} bytes it printed matched {}",
                v.pattern
            ),
            (false, true) => "it printed nothing".into(),
            (false, false) => format!("nothing it printed matched {}", v.pattern),
        },
    )
}

/// The longest version text [`version_text`] keeps.
const VERSION_MAX: usize = 80;

/// The program's version text, for the handler report: `<program> --version`, then `-V`
/// when that fails or prints nothing, each run as [`probe_version`] runs it, bounded by
/// [`VERSION_TIMEOUT`] and [`VERSION_READ_CAP`]. The first line with a letter or digit
/// (stdout, else stderr), box-drawing `|` and `-` trimmed off and spaces collapsed, at most
/// 80 characters. Empty when neither answers. It runs the program: call it off an async
/// runtime's workers.
pub fn version_text(program: &Path) -> String {
    for flag in ["--version", "-V"] {
        let Ok(ran) = run_capped(program, &[flag.to_string()], VERSION_TIMEOUT, false) else {
            continue;
        };
        if !ran.cut && !ran.status.is_some_and(|s| s.success()) {
            continue;
        }
        if let Some(v) = ran.texts.iter().find_map(|t| version_line(t)) {
            return v;
        }
    }
    String::new()
}

/// The first line of `text` holding a letter or digit, tidied (see [`version_text`]).
fn version_line(text: &str) -> Option<String> {
    let line = text
        .lines()
        .find(|l| l.chars().any(|c| c.is_alphanumeric()))?;
    let tidy = line
        .trim_matches(|c: char| c == '|' || c == '-' || c.is_whitespace())
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    Some(tidy.chars().take(VERSION_MAX).collect())
}

/// What one run of a probed program gave: its stdout and stderr as read (at most
/// [`VERSION_READ_CAP`] bytes each), whether it was stopped at that cap, and how it ended
/// (`None`: it gave no answer in time, or was stopped at the cap first).
struct Ran {
    texts: [String; 2],
    cut: bool,
    status: Option<std::process::ExitStatus>,
}

/// Run `program` once with `args` (no shell, stdin closed, the cleared environment of
/// [`crate::child::plugin_env`], its own process group, killed whole on every way out)
/// and read what it prints, waiting at most `timeout`. `Err` only when it could not be
/// run. A program that fills a pipe to the cap is stopped there, unless `to_its_end`:
/// then what it prints past the cap is read and dropped, and the run lasts until the
/// program has ended and its pipes are closed, or the timeout.
fn run_capped(
    program: &Path,
    args: &[String],
    timeout: Duration,
    to_its_end: bool,
) -> Result<Ran, String> {
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env_clear()
        .envs(crate::child::plugin_env(std::env::vars_os()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("it could not be run: {e}"))?;
    // The group id is the leader's pid (`process_group(0)`). Killed whole on every way
    // out, so nothing the program started outlives the probe or holds its pipes.
    let mut group = crate::child::Group(Some(child.id()));
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    ];
    // Each pipe read on a thread of its own, what it read kept where the probe can take
    // it whenever it stops waiting: a program that leaves a child of its own holding the
    // pipe open never holds the probe past its timeout (and the group kill ends that
    // child, so its reader ends too).
    let readers = pipes.map(|pipe| {
        let got = Arc::new(Mutex::new(Vec::new()));
        let state = Arc::new(AtomicU8::new(AT_END));
        if let Some(pipe) = pipe {
            state.store(READING, Ordering::Release);
            let (got, state) = (got.clone(), state.clone());
            std::thread::spawn(move || {
                let mut pipe = pipe;
                let end = read_capped(&mut pipe, &got);
                state.store(end, Ordering::Release);
                if end == AT_CAP && to_its_end {
                    // Past the cap nothing is kept, but the program is not left
                    // writing to a full or closed pipe: it must be able to end.
                    let _ = std::io::copy(&mut pipe, &mut std::io::sink());
                    state.store(DRAINED, Ordering::Release);
                }
            });
        }
        (got, state)
    });
    let deadline = Instant::now() + timeout;
    let mut status = None;
    let cut = loop {
        if status.is_none() {
            status = child.try_wait().ok().flatten();
        }
        let states = readers.each_ref().map(|(_, s)| s.load(Ordering::Acquire));
        let capped = states.iter().any(|s| *s == AT_CAP || *s == DRAINED);
        if capped && !to_its_end {
            break true;
        }
        if status.is_some() && states.iter().all(|s| *s == AT_END || *s == DRAINED) {
            break capped;
        }
        if Instant::now() >= deadline {
            break capped;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    // The whole group, before a leader still running is reaped (its id is the group's
    // until then), and once only: the id is let go so the drop does not send it again.
    group.kill();
    group.0 = None;
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let texts = readers.map(|(got, _)| {
        let got = got.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&got).into_owned()
    });
    Ok(Ran { texts, cut, status })
}

/// Read `pipe` into `into` until its end or [`VERSION_READ_CAP`] bytes: [`AT_END`] or
/// [`AT_CAP`]. A read error is the end.
fn read_capped(mut pipe: impl Read, into: &Mutex<Vec<u8>>) -> u8 {
    let mut buf = [0u8; 1024];
    loop {
        let room = VERSION_READ_CAP - into.lock().unwrap_or_else(|e| e.into_inner()).len();
        if room == 0 {
            return AT_CAP;
        }
        let want = room.min(buf.len());
        match pipe.read(&mut buf[..want]) {
            Ok(0) => return AT_END,
            Ok(n) => into
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return AT_END,
        }
    }
}

/// How a probed program ended, for people: `it exited with status <n>`, or `it was
/// killed by signal <n>`.
fn exit_text(status: std::process::ExitStatus) -> String {
    if let Some(code) = status.code() {
        return format!("it exited with status {code}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return format!("it was killed by signal {signal}");
        }
    }
    format!("it ended: {status}")
}

/// The dotted numbers `text` starts with (`0.4.0` of `0.4.0-rc1`), each without its
/// leading zeros, and the rest of `text`; `None` when it does not start with a digit or
/// a dot follows no digit.
pub fn dotted_numbers(text: &str) -> Option<(Vec<&str>, &str)> {
    let mut numbers = Vec::new();
    let mut rest = text;
    loop {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        let n = rest[..digits].trim_start_matches('0');
        numbers.push(if n.is_empty() { "0" } else { n });
        rest = &rest[digits..];
        match rest.strip_prefix('.') {
            Some(after) if after.starts_with(|c: char| c.is_ascii_digit()) => rest = after,
            _ => return Some((numbers, rest)),
        }
    }
}

/// Whether the version `read` is at least `min`, both dotted numbers compared number by
/// number (`0.10.0` over `0.4.0`), a missing number read as 0 (`0.4` is `0.4.0`). What
/// follows the numbers is ignored (`0.4.0-rc1` reads `0.4.0`). A `read` that does not
/// start with a number is never at least anything; a `min` that does not is no floor.
pub fn version_at_least(read: &str, min: &str) -> bool {
    let Some((read, _)) = dotted_numbers(read) else {
        return false;
    };
    let Some((min, _)) = dotted_numbers(min) else {
        return true;
    };
    for i in 0..read.len().max(min.len()) {
        let a = read.get(i).copied().unwrap_or("0");
        let b = min.get(i).copied().unwrap_or("0");
        // Without leading zeros, the longer number is the larger.
        match a.len().cmp(&b.len()).then_with(|| a.cmp(b)) {
            std::cmp::Ordering::Greater => return true,
            std::cmp::Ordering::Less => return false,
            std::cmp::Ordering::Equal => {}
        }
    }
    true
}

/// The variables that name a row's program instead of a `PATH` search:
/// `ZETA_HANDLER_<PROGRAM>` for `programs[0]` (upper-cased, every other character
/// `_`), then `ZETA_DUMP1090` when that program is `dump1090` (the older name).
pub fn handler_vars(programs: &[String]) -> Vec<String> {
    let Some(first) = programs.first() else {
        return vec![];
    };
    let name: String = first
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    let mut vars = vec![format!("ZETA_HANDLER_{name}")];
    if first == "dump1090" {
        vars.push("ZETA_DUMP1090".into());
    }
    vars
}

/// The program a row runs, from this process's environment: see [`find_program`].
pub fn find_handler(programs: &[String]) -> Option<PathBuf> {
    let over = handler_vars(programs)
        .iter()
        .find_map(|v| std::env::var_os(v).filter(|x| !x.is_empty()));
    find_program(programs, over, std::env::var_os("PATH"))
}

/// The program to run: the override `over` when set (it must be an absolute path to an
/// executable file, else there is none: a set override is never passed over for
/// `PATH`), else the first of `programs` that is an absolute path to an executable or
/// an executable in a `path` directory.
pub fn find_program(
    programs: &[String],
    over: Option<OsString>,
    path: Option<OsString>,
) -> Option<PathBuf> {
    if let Some(p) = over.map(PathBuf::from) {
        return (p.is_absolute() && is_executable(&p)).then_some(p);
    }
    programs.iter().find_map(|name| {
        let p = Path::new(name);
        if p.is_absolute() {
            return is_executable(p).then(|| p.to_path_buf());
        }
        if name.contains('/') {
            return None;
        }
        std::env::split_paths(path.as_deref()?)
            .map(|dir| dir.join(name))
            .find(|c| is_executable(c))
    })
}

/// The package managers an install hint can name, in the order the hint prefers them.
pub const PACKAGE_MANAGERS: [&str; 5] = ["apt", "dnf", "brew", "snap", "flatpak"];

/// Which of [`PACKAGE_MANAGERS`] are executables in a `path` directory, in that order.
pub fn package_managers_on(path: Option<OsString>) -> Vec<&'static str> {
    PACKAGE_MANAGERS
        .into_iter()
        .filter(|tool| find_program(&[(*tool).to_string()], None, path.clone()).is_some())
        .collect()
}

/// The package managers this host has on `PATH`, probed once per process.
pub fn host_package_managers() -> &'static [&'static str] {
    static HOST: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
    HOST.get_or_init(|| package_managers_on(std::env::var_os("PATH")))
}

/// Whether `p` is a file this process may execute (on Unix, any execute bit set).
pub fn is_executable(p: &Path) -> bool {
    let Ok(m) = std::fs::metadata(p) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        m.is_file() && m.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        m.is_file()
    }
}

/// The `index`th handler of `row` (a program row's program is its handler 0), found
/// with [`find_handler`]: `Err("<id>: handler <programs[0]> not found (tried <programs
/// joined>)")` when it is not on this host, `Err("<id>: no handler <index>")` when the
/// row has no such handler.
pub fn resolve(row: &ModeRow, index: usize) -> Result<PathBuf, String> {
    let id = &row.id.0;
    let blocks = row.handler_blocks();
    let programs = blocks
        .get(index)
        .ok_or_else(|| format!("{id}: no handler {index}"))?
        .programs;
    find_handler(programs).ok_or_else(|| {
        format!(
            "{id}: handler {} not found (tried {})",
            programs.first().map_or("", String::as_str),
            programs.join(", ")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn find_program_honours_override_then_absolute_then_path_order() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let make = |p: &Path| {
            std::fs::write(p, "#!/bin/sh\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        };
        make(&b.join("readsb"));
        make(&b.join("dump1090-fa"));
        // A non-executable dump1090 earlier in PATH is passed over.
        std::fs::write(a.join("dump1090"), "").unwrap();
        let path = std::env::join_paths([&a, &b]).unwrap();
        let progs = names(&["dump1090", "dump1090-fa", "readsb"]);
        assert_eq!(
            find_program(&progs, None, Some(path.clone())),
            Some(b.join("dump1090-fa"))
        );
        let over = b.join("readsb");
        assert_eq!(
            find_program(&progs, Some(over.clone().into()), Some(path.clone())),
            Some(over.clone())
        );
        // A set override that is relative or missing is no program, never PATH's.
        assert_eq!(
            find_program(&progs, Some("readsb".into()), Some(path.clone())),
            None
        );
        assert_eq!(
            find_program(&progs, Some(a.join("nope").into()), Some(path.clone())),
            None
        );
        // An absolute name in the row is used as is.
        let abs = names(&[over.to_str().unwrap()]);
        assert_eq!(find_program(&abs, None, None), Some(over));
        assert_eq!(
            find_program(&progs, None, Some("/nonexistent".into())),
            None
        );
        assert_eq!(find_program(&progs, None, None), None);
    }

    /// An override naming a file that is not executable is missing, as a `PATH`
    /// candidate would be (and is never passed over for `PATH`).
    #[cfg(unix)]
    #[test]
    fn a_non_executable_override_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("dump1090");
        std::fs::write(&plain, "#!/bin/sh\n").unwrap();
        let progs = names(&["dump1090"]);
        let path = std::env::join_paths([dir.path()]).unwrap();
        assert_eq!(
            find_program(&progs, Some(plain.clone().into()), Some(path)),
            None
        );
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            find_program(&progs, Some(plain.clone().into()), None),
            Some(plain)
        );
    }

    #[test]
    fn version_line_skips_borders() {
        let text = "-----\n| dump1090 ModeS Receiver      dump1090-fa 8.2-1 |\n| build |\n";
        assert_eq!(
            version_line(text).unwrap(),
            "dump1090 ModeS Receiver dump1090-fa 8.2-1"
        );
        assert_eq!(
            version_line("multimon-ng 1.3.0\n").unwrap(),
            "multimon-ng 1.3.0"
        );
        assert!(version_line("\n---\n").is_none());
    }

    #[test]
    fn handler_vars_map_the_first_program() {
        assert_eq!(
            handler_vars(&names(&["dump1090", "readsb"])),
            ["ZETA_HANDLER_DUMP1090", "ZETA_DUMP1090"]
        );
        assert_eq!(
            handler_vars(&names(&["multimon-ng"])),
            ["ZETA_HANDLER_MULTIMON_NG"]
        );
        assert!(handler_vars(&[]).is_empty());
    }

    /// A handler no host has is named with what was tried; an index past the row's
    /// handlers is named as such. (No `PATH` or `ZETA_HANDLER_*` is set here: the
    /// program's name is one nothing installs.)
    #[test]
    fn resolve_names_the_missing_handler() {
        let mut v: serde_json::Value =
            serde_json::from_str(include_str!("../../../../modes/pocsag_decode.json")).unwrap();
        v["decoder"]["handlers"] = serde_json::json!([{
            "programs": ["zeta-no-such-handler"],
            "install": {"url": "https://example.invalid"}
        }]);
        let row = super::super::parse(&v.to_string()).unwrap();
        assert_eq!(
            resolve(&row, 0).unwrap_err(),
            "pocsag_decode: handler zeta-no-such-handler not found (tried zeta-no-such-handler)"
        );
        assert_eq!(resolve(&row, 1).unwrap_err(), "pocsag_decode: no handler 1");
    }
}
