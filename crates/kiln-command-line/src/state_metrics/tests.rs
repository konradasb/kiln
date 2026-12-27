//! Tests of the metrics of the state.

use std::collections::BTreeSet;

use serde_json::Value;

use super::*;

/// Returns the samples with the value 1.
fn current(state: VmState, stop_reason: Option<StopReason>) -> Vec<String> {
    let mut document = Exposition::default();
    write_state(&mut document, "web", state, stop_reason);
    let text = document.into_text();
    let samples = text.lines().filter_map(|line| line.strip_suffix(" 1"));
    samples.map(str::to_owned).collect()
}

#[test]
fn only_a_stopped_vm_has_a_reason() {
    let running = r#"kiln_vm_state{vm="web",state="running"}"#;
    assert_eq!(current(VmState::Running, None), [running]);
    let stopped = r#"kiln_vm_state{vm="web",state="stopped"}"#;
    for reason in STOP_REASONS {
        let sample = format!(r#"kiln_vm_stop_reason{{vm="web",reason="{reason}"}}"#);
        assert_eq!(current(VmState::Stopped, Some(reason)), [stopped, &sample]);
    }
}

#[test]
fn every_reason_of_the_api_has_a_sample() {
    let api = include_str!("../../../../docs/openapi.json");
    let api: Value = serde_json::from_str(api).unwrap();
    let schema = &api["components"]["schemas"]["StopReason"]["oneOf"];
    let reasons = schema.as_array().unwrap().iter();
    let reasons: BTreeSet<_> = reasons
        .map(|reason| reason["const"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        reasons,
        STOP_REASONS.map(|reason| reason.to_string()).into()
    );
}
