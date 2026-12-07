//! What a `modes_reload` changed: the rows added, removed and changed, and each row and
//! handler whose state moved, from the registry in force before it to the one after.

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
    /// Each row and handler, kept by the reload, whose state changed, by mode id: the row
    /// first, then its handlers in its order.
    pub states: Vec<ModeStateChange>,
    /// What a start prints of the rows read: one line per broken row or handler file
    /// (naming the file), then one per program looked up.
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
    /// The state before the reload.
    pub was: ModeState,
    /// The state after it.
    pub now: ModeState,
    /// Why it is not ready now; `null` when it is.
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
/// before), as `modes_list` reports them under `policy`.
fn state_changes(o: &LoadedMode, n: &LoadedMode, policy: &HandlerPolicy) -> Vec<ModeStateChange> {
    let mode = n.row.id.0.clone();
    let mut changes = Vec::new();
    let (was, now) = (reported(o, policy), reported(n, policy));
    if was.state != now.state {
        changes.push(ModeStateChange {
            mode: mode.clone(),
            handler: None,
            was: was.state,
            now: now.state,
            reason: now.reason,
        });
    }
    for h in n.listed_handlers() {
        let Some(oh) = o.listed_handlers().find(|oh| oh.id == h.id) else {
            continue;
        };
        if oh.state != h.state {
            changes.push(ModeStateChange {
                mode: mode.clone(),
                handler: Some(h.id.clone()),
                was: oh.state,
                now: h.state,
                reason: h.reason.clone(),
            });
        }
    }
    changes
}
