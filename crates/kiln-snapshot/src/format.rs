//! Format versions, and the migration between them.
//!
//! A format version applies to the complete machine state. Every change of the state in a new
//! release requires a new version, even an additional field or virtio feature. Otherwise, an older
//! Kiln would ignore the field and restore an incorrect guest, or report a damaged state.
//!
//! **To change the state after a release:** increment [`NEWEST`], and add a step to `STEPS` that
//! converts the previous format to the new one. Never change a released step. Steps operate on JSON
//! only, because the types of older formats do not exist any more. Tests restore snapshots of each
//! release (`crates/kiln-vmm/tests/snapshots`), and compare the types of the state with a record of
//! each format.
//!
//! **To drop a format:** increment [`OLDEST`], and remove the first step. Each release must support
//! all formats of its major version and of the previous one. `docs/snapshot-format.md` lists the
//! supported releases.

use serde_json::Value;

/// The oldest format that this version can read.
pub const OLDEST: u32 = 1;

/// The newest format that this version can read, and the only one that it writes.
pub const NEWEST: u32 = 4;

/// The migration from a format to the next one.
#[derive(Clone, Copy)]
enum Step {
    /// Each state of the format is also a state of the next one.
    Unchanged,
    /// Converts a state. Fails with a description if the state does not match its format.
    #[cfg_attr(not(test), expect(dead_code, reason = "no format requires it yet"))]
    Convert(fn(Value) -> Result<Value, String>),
}

/// The migration steps. The first step converts from [`OLDEST`].
const STEPS: &[Step] = &[
    // Format 2 has additional fields, which are all optional.
    Step::Unchanged,
    // Format 3 has additional optional fields, such as the number of queues of a device,
    // and additional virtio features.
    Step::Unchanged,
    // Format 4 has additional optional fields: the deadline of the VM, the addresses of the pmem
    // devices, the identities of shared files and of disks, and the states of the real-time clock,
    // of vhost-user back ends and of the interrupt controller of macOS.
    Step::Unchanged,
];

/// Converts a state from a supported format to the newest one. Fails with a description if the
/// state does not match its format.
pub(crate) fn upgrade(state: Vec<u8>, format: u32) -> Result<Vec<u8>, String> {
    upgrade_with(STEPS, state, format.saturating_sub(OLDEST))
}

/// Applies the steps after the first `done` ones.
fn upgrade_with(steps: &[Step], state: Vec<u8>, done: u32) -> Result<Vec<u8>, String> {
    let done = usize::try_from(done).unwrap_or(usize::MAX);
    let left = steps.iter().skip(done);
    let mut conversions = left
        .filter_map(|step| match step {
            Step::Unchanged => None,
            Step::Convert(convert) => Some(convert),
        })
        .peekable();
    // A JSON tree can need many times the memory of its text.
    if conversions.peek().is_none() {
        return Ok(state);
    }
    let invalid = |error: serde_json::Error| error.to_string();
    let tree = serde_json::from_slice(&state).map_err(invalid)?;
    drop(state);
    let tree = conversions.try_fold(tree, |tree, convert| convert(tree))?;
    // Deserialising directly from the tree would instantiate all deserialisers a second time, which
    // adds 0.3 MB to the binary.
    serde_json::to_vec(&tree).map_err(invalid)
}

#[cfg(test)]
mod state_types;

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
        let rename = Step::Convert(|mut state| {
            let fields = state.as_object_mut().ok_or("it has no fields")?;
            let old = fields.remove("old").ok_or("`old` is missing")?;
            fields.insert("new".to_owned(), old);
            Ok(state)
        });
        let add = Step::Convert(|mut state| {
            state["added"] = json!(false);
            Ok(state)
        });
        let steps = [rename, Step::Unchanged, add];
        let upgrade = |state: Value, done| {
            let state = upgrade_with(&steps, state.to_string().into_bytes(), done)?;
            Ok(serde_json::from_slice::<Value>(&state).unwrap())
        };
        let newest = json!({ "new": 1, "added": false });
        assert_eq!(upgrade(json!({ "old": 1 }), 0), Ok(newest.clone()));
        assert_eq!(upgrade(json!({ "new": 1 }), 1), Ok(newest.clone()));
        assert_eq!(upgrade(json!({ "new": 1 }), 2), Ok(newest.clone()));
        assert_eq!(upgrade(newest.clone(), 3), Ok(newest));
        let error: Result<_, String> = upgrade(json!({ "new": 1 }), 0);
        assert_eq!(error, Err("`old` is missing".to_owned()));
    }

    #[test]
    fn a_state_that_needs_no_conversion_is_not_parsed() {
        let state = b"not JSON".to_vec();
        let steps = [Step::Convert(Ok), Step::Unchanged];
        assert_eq!(upgrade_with(&steps, state.clone(), 1), Ok(state.clone()));
        upgrade_with(&steps, state, 0).unwrap_err();
    }
}
