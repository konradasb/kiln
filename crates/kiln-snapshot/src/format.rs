//! Format versions, and the migration between them.
//!
//! A format version applies to the complete machine state. Every change of the state in a new
//! release requires a new version, even an additional field or virtio feature. Otherwise, an older
//! Kiln would ignore the field and restore an incorrect guest, or report a damaged state.
//!
//! **To change the state after a release:** increment [`NEWEST`], and add a step to `STEPS` that
//! converts the previous format to the new one. Never change a released step. Steps operate on JSON
//! only, because the types of older formats do not exist any more. Tests restore snapshots of each
//! release (`crates/kiln-vmm/tests/snapshots`).
//!
//! **To drop a format:** increment [`OLDEST`], and remove the first step. Each minor release must
//! support at least the formats of the two previous minor releases. `docs/snapshot-format.md` lists
//! the supported releases.

use serde_json::Value;

/// The oldest format that this version can read.
pub const OLDEST: u32 = 1;

/// The newest format that this version can read, and the only one that it writes.
pub const NEWEST: u32 = 3;

/// Converts a state to the next format. Fails with a description if the state does not match its
/// format.
type Step = fn(Value) -> Result<Value, String>;

/// The migration steps. The first step converts from [`OLDEST`].
const STEPS: &[Step] = &[
    // Format 2 has additional fields, which are all optional.
    Ok,
    // Format 3 has additional optional fields, such as the number of queues of a device,
    // and additional virtio features.
    Ok,
];

/// Converts a state from a supported format to the newest one.
pub(crate) fn upgrade(state: Value, format: u32) -> Result<Value, String> {
    upgrade_with(STEPS, state, format.saturating_sub(OLDEST))
}

/// Applies the steps after the first `done` ones.
fn upgrade_with(steps: &[Step], state: Value, done: u32) -> Result<Value, String> {
    let done = usize::try_from(done).unwrap_or(usize::MAX);
    let mut left = steps.iter().skip(done);
    left.try_fold(state, |state, step| step(state))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn there_is_a_step_from_each_format_to_the_next() {
        let steps = u32::try_from(STEPS.len()).unwrap();
        assert_eq!(steps, NEWEST - OLDEST);
    }

    #[test]
    fn a_state_takes_only_the_remaining_steps() {
        let rename: Step = |mut state| {
            let fields = state.as_object_mut().ok_or("it has no fields")?;
            let old = fields.remove("old").ok_or("`old` is missing")?;
            fields.insert("new".to_owned(), old);
            Ok(state)
        };
        let add: Step = |mut state| {
            state["added"] = json!(false);
            Ok(state)
        };
        let steps = [rename, add];
        let newest = json!({ "new": 1, "added": false });
        assert_eq!(
            upgrade_with(&steps, json!({ "old": 1 }), 0),
            Ok(newest.clone())
        );
        assert_eq!(
            upgrade_with(&steps, json!({ "new": 1 }), 1),
            Ok(newest.clone())
        );
        assert_eq!(upgrade_with(&steps, newest.clone(), 2), Ok(newest));
        let error = upgrade_with(&steps, json!({ "new": 1 }), 0);
        assert_eq!(error, Err("`old` is missing".to_owned()));
    }
}
