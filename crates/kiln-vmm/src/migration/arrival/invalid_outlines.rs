//! Tests of outlines that the destination refuses before it needs a hypervisor.

use std::os::unix::net::UnixStream;
use std::thread;

use kiln_error_codes::ErrorCode;
use kiln_migration::{DepartingVm, Offer};
use serde_json::{Value, json};

use super::*;

/// Offers a VM with this spec. Returns the error of the destination, after a check that the source
/// receives the same reason.
fn refuse(spec: &Value) -> String {
    let (source, destination) = UnixStream::pair().unwrap();
    // The parser stops at the spec, before it misses the processor.
    let outline = json!({
        "kiln": "1.2.3",
        "architecture": ARCH,
        "spec": spec,
    });
    let destination = thread::spawn(move || {
        let error = ArrivingVm::receive(OwnedFd::from(destination).into()).unwrap_err();
        assert_eq!(error.code(), ErrorCode::MigrationNotSupported);
        error.to_string()
    });
    let offer = Offer {
        outline: serde_json::to_vec(&outline).unwrap(),
        counter_hz: None,
    };
    let refused = DepartingVm::offer(&source, &source, &offer).map(drop);
    let error = destination.join().unwrap();
    let Err(MigrationError::Refused(refusal)) = refused else {
        panic!("the destination has not refused the VM: {refused:?}");
    };
    // The end of a long reason does not fit into the refusal.
    let detail = refusal.detail.trim_end_matches('…');
    assert!(error.starts_with(detail), "{detail}");
    error
}

#[test]
fn the_error_names_the_problem_of_the_outline() {
    let networks = vec![json!({}); 257];
    let error = refuse(&json!({ "networks": networks }));
    let limit = "a VM can have at most 256 entries in `networks`";
    assert!(error.contains(limit), "{error}");
    let error = refuse(&json!({ "feature": 1 }));
    assert!(error.contains("unknown field `feature`"), "{error}");
    assert!(error.contains("a later version"), "{error}");
}

#[test]
fn the_length_of_the_error_is_limited() {
    let field = "a".repeat(1 << 20);
    let error = refuse(&json!({ field: 1 }));
    assert!(error.contains("unknown field `aaa"), "{error}");
    assert!(error.len() < 4096, "{}", error.len());
}
