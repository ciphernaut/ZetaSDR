//! What a `modes_reload` changed: the rows added, removed and changed, and each row and
//! handler whose state moved, from the registry in force before it to the one after.

use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::policy::{HandlerPolicy, reported};
use super::{LoadedMode, ModeRegistry, ModeState, nullable, require_all};

/// The answer of `modes_reload`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields)]
pub struct ModesReloaded {
    /// The ids of the rows the reload added, sorted.
    pub added: Vec<String>,
    /// The ids of the rows it removed, sorted.
    pub removed: Vec<String>,
    /// The ids of the rows read again whose row or file differs, sorted.
    pub changed: Vec<String>,
    /// Each row kept by the reload whose state changed, and each handler of such a row
    /// whose state changed, that is new to it or that left it, by mode id: the row first,
    /// then its handlers in its order, then those it lost.
    pub states: Vec<ModeStateChange>,
    /// One line per configured directory that could not be read, then what a start
    /// prints of the rows read: one line per broken row or handler file (naming the
    /// file), then one per program looked up.
    pub report: Vec<String>,
}

/// One row or handler whose state a `modes_reload` changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(deny_unknown_fields, transform = require_all)]
pub struct ModeStateChange {
    /// The mode's id.
    pub mode: String,
    /// The handler's id; `null` for the row as `modes_list` reports it.
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
    #[serde(deserialize_with = "nullable")]
    pub handler: Option<String>,
    /// The state before the reload; `null` for a handler new to the mode.
    #[schemars(required, schema_with = "super::nullable_enum::<ModeState>")]
    #[serde(deserialize_with = "nullable")]
    pub was: Option<ModeState>,
    /// The state after it; `null` for a handler the mode lost.
    #[schemars(required, schema_with = "super::nullable_enum::<ModeState>")]
    #[serde(deserialize_with = "nullable")]
    pub now: Option<ModeState>,
    /// Why it is not ready now; `null` when it is, or is gone.
    #[schemars(required, schema_with = "crate::types::nullable::<String>")]
    #[serde(deserialize_with = "nullable")]
    pub reason: Option<String>,
}

impl ModesReloaded {
    /// What changed from `old` to `new`, the rows' states as `modes_list` reports them
    /// under `policy`, with `report`.
    pub fn between(
        old: &ModeRegistry,
        new: &ModeRegistry,
        policy: &HandlerPolicy,
        report: Vec<String>,
    ) -> ModesReloaded {
        let ids = |r: &ModeRegistry| r.all().iter().map(|m| m.row.id.0.clone()).collect();
        let (was, now): (Vec<String>, Vec<String>) = (ids(old), ids(new));
        let mut answer = ModesReloaded {
            added: now.iter().filter(|id| !was.contains(id)).cloned().collect(),
            removed: was.iter().filter(|id| !now.contains(id)).cloned().collect(),
            changed: Vec::new(),
            states: Vec::new(),
            report,
        };
        for n in new.all() {
            let Some(o) = old.get(&n.row.id.0) else {
                continue;
            };
            if o.row != n.row || o.file != n.file {
                answer.changed.push(n.row.id.0.clone());
            }
            answer.states.extend(state_changes(o, n, policy));
        }
        answer
    }
}

/// The row `n` and each of its listed handlers whose state differs from `o`'s (its row
/// before), as `modes_list` reports them under `policy`; then each handler `o` listed and
/// `n` does not (`now` `null`). A handler `n` lists and `o` did not has `was` `null`.
fn state_changes(o: &LoadedMode, n: &LoadedMode, policy: &HandlerPolicy) -> Vec<ModeStateChange> {
    let mode = n.row.id.0.clone();
    let mut changes = Vec::new();
    let (was, now) = (reported(o, policy), reported(n, policy));
    if was.state != now.state {
        changes.push(ModeStateChange {
            mode: mode.clone(),
            handler: None,
            was: Some(was.state),
            now: Some(now.state),
            reason: now.reason,
        });
    }
    for h in n.listed_handlers() {
        let was = o
            .listed_handlers()
            .find(|oh| oh.id == h.id)
            .map(|oh| oh.state);
        if was != Some(h.state) {
            changes.push(ModeStateChange {
                mode: mode.clone(),
                handler: Some(h.id.clone()),
                was,
                now: Some(h.state),
                reason: h.reason.clone(),
            });
        }
    }
    for oh in o.listed_handlers() {
        if !n.listed_handlers().any(|h| h.id == oh.id) {
            changes.push(ModeStateChange {
                mode: mode.clone(),
                handler: Some(oh.id.clone()),
                was: Some(oh.state),
                now: None,
                reason: None,
            });
        }
    }
    changes
}

/// A line for each configured directory, `--modes-dir` then `--handlers-dir`, that cannot
/// be read: it loads as empty, so every row or handler file it held is gone. A missing
/// directory is no error at a start, so it is named only when `old` holds a file of it
/// (one moved away since); any other error always is.
pub fn unreadable_dirs(
    old: &ModeRegistry,
    modes_dir: Option<&Path>,
    handlers_dir: Option<&Path>,
) -> Vec<String> {
    let held = |dir: &Path| {
        let mut files = old
            .all()
            .iter()
            .map(|m| m.file.as_str())
            .chain(old.handler_files().iter().map(|f| f.file.as_str()));
        files.any(|f| Path::new(f).starts_with(dir))
    };
    let dirs = [
        ("modes", "its rows", modes_dir),
        ("handlers", "its handler files", handlers_dir),
    ];
    dirs.into_iter()
        .filter_map(|(what, files, dir)| {
            let dir = dir?;
            let e = std::fs::read_dir(dir).err()?;
            let gone = e.kind() == std::io::ErrorKind::NotFound;
            (!gone || held(dir)).then(|| {
                format!(
                    "zeta: {what} dir {}: cannot be read ({e}); {files} are not loaded",
                    dir.display()
                )
            })
        })
        .collect()
}
