//! Tests of the preparation of children.

use serde_json::json;

use super::*;

/// Returns a spec whose devices have IDs.
fn spec(document: serde_json::Value) -> VmSpec {
    let mut spec: VmSpec = serde_json::from_value(document).unwrap();
    spec.name_devices();
    spec
}

#[test]
fn the_number_of_children_in_a_request_depends_on_their_files() {
    assert_eq!(children_at_once(&VmSpec::default()).unwrap(), 63);
    let network = json!({ "backend": "automatic" });
    let full = spec(json!({
        "networks": [network, network],
        "vsock": {},
        "disks": [{ "path": "/a", "overlay": "/b" }, { "path": "/c", "read_only": true }],
    }));
    // Each child requires 11 descriptors, and the VM itself 2.
    let expected = (MAX_PASSED_FILES - 2) / 11;
    assert_eq!(children_at_once(&full).unwrap(), expected);
}

#[test]
fn each_queue_of_a_network_card_requires_a_file() {
    // Beside those of the network, each child requires 4 descriptors.
    for (network, files) in [
        (json!({ "backend": "automatic", "queues": 4 }), 4 + 5),
        (json!({ "backend": "automatic", "queues": 64 }), 4 + 65),
        (json!({ "tap": "tap0", "queues": 4 }), 4 + 4),
        (json!({ "tap": "tap0", "queues": 4, "vhost": true }), 4 + 8),
        (json!({ "backend": "user" }), 4 + 1),
    ] {
        let count = children_at_once(&spec(json!({ "networks": [network] }))).unwrap();
        assert_eq!(count, MAX_PASSED_FILES / files);
    }
}

#[test]
fn a_child_with_too_many_files_is_refused() {
    let card = json!({ "backend": "automatic", "queues": 64 });
    let networks = |count| spec(json!({ "networks": vec![card.clone(); count] }));
    assert_eq!(children_at_once(&networks(3)).unwrap(), 1);
    let failure = children_at_once(&networks(4)).unwrap_err();
    assert_eq!(failure.code, ErrorCode::InvalidValue);
    assert!(
        failure.detail.contains("264 open files"),
        "{}",
        failure.detail
    );
}
