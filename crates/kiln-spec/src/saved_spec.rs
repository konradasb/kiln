//! The spec in the saved state of a VM.
//!
//! The state of an untrusted snapshot can be hundreds of times larger than any other document with
//! a spec. Some lists in a spec, such as the layers of a disk, need many times the size of their
//! text in memory, so the text has a limit of its own. The limit applies before the spec is parsed.

use kiln_units::ByteSize;
use serde::de::{Deserialize, Deserializer, Error};
use serde_json::value::RawValue;

use crate::VmSpec;

/// The maximum size of a saved spec as text. A document with a spec, or a request that adds a
/// device, has at most 1 MiB, and all lists that a user writes together are much smaller.
const MAX_SIZE: ByteSize = ByteSize::from_mib(16);

/// Deserializes the spec in a saved state, for `deserialize_with` on the field `spec`. The
/// deserializer must be that of `serde_json`.
///
/// # Errors
///
/// Fails if the text of the spec is too large, or if the spec is invalid.
pub fn saved_spec<'de, D: Deserializer<'de>>(source: D) -> Result<VmSpec, D::Error> {
    let text = Box::<RawValue>::deserialize(source)?;
    if text.get().len() > MAX_SIZE.as_usize() {
        return Err(Error::custom(format_args!(
            "the maximum size of `spec` is {MAX_SIZE} as JSON"
        )));
    }
    // The position in this error is that in the text of the spec.
    let spec = serde_json::from_str(text.get());
    spec.map_err(|error| Error::custom(format_args!("`spec` is invalid: {error}")))
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::json;

    use super::*;

    /// A state with a spec.
    #[derive(Debug, Deserialize)]
    struct State {
        /// The spec.
        #[serde(deserialize_with = "saved_spec")]
        spec: VmSpec,
    }

    #[test]
    fn a_saved_spec_can_be_read_from_text_and_from_a_tree() {
        let state = json!({ "spec": { "name": "web", "disks": [{ "path": "/a" }] } });
        let from_text: State = serde_json::from_str(&state.to_string()).unwrap();
        assert_eq!(from_text.spec.name.as_deref(), Some("web"));
        let from_tree: State = serde_json::from_value(state).unwrap();
        assert_eq!(from_tree.spec, from_text.spec);
    }

    #[test]
    fn the_text_of_a_saved_spec_has_a_limit() {
        // Spaces need no memory after the parsing.
        let parsed = |size: usize| {
            let spec = format!("{{{}}}", " ".repeat(size - 2));
            serde_json::from_str::<State>(&format!(r#"{{"spec":{spec}}}"#))
        };
        assert_eq!(parsed(16 << 20).unwrap().spec, VmSpec::default());
        let problem = parsed((16 << 20) + 1).unwrap_err().to_string();
        let expected = "the maximum size of `spec` is 16MiB as JSON";
        assert!(problem.starts_with(expected), "{problem}");
    }

    #[test]
    fn an_error_names_the_spec_and_the_cause() {
        let refused = serde_json::from_str::<State>(r#"{ "spec": { "other": 1 } }"#);
        let problem = refused.unwrap_err().to_string();
        let expected = "`spec` is invalid: unknown field `other`";
        assert!(problem.starts_with(expected), "{problem}");
        let refused = serde_json::from_str::<State>("{}").unwrap_err();
        assert!(refused.to_string().starts_with("missing field `spec`"));
    }
}
