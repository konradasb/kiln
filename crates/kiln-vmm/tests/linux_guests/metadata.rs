//! The metadata service, accessed from Linux.

use kiln_spec::Metadata;
use kiln_vmm::{Action, Vm};
use serde_json::{Value, json};

use crate::automatic_network::{
    Outside, guest_address, spec, wait_for_answer, wait_until_nothing_is_left,
};
use crate::reach::{ANSWER_ONCE, OBEY, ask};
use crate::snapshots::{restore_with, save_paused};

/// Defines `get` to print a value, and sets `T` to a token.
const PREPARE: &str = r#"ask() { printf "$1\r\n\r\n" | busybox nc -w 5 169.254.169.254 80; }; \
    T=$(ask "PUT /latest/api/token HTTP/1.1\r\nX-aws-ec2-metadata-token-ttl-seconds: 60" \
    | busybox tail -n 1); \
    get() { ask "GET $1 HTTP/1.1\r\nX-aws-ec2-metadata-token: $T"; echo; }"#;

/// Requests the hostname with a token, without one, and over a separate route that requires the
/// address of the network card.
const ASK_NAME: &str = r"get /name | busybox tail -n 1; T=no; get /name; \
    busybox ip route replace 169.254.169.254 dev eth0; ";

fn metadata(document: &Value) -> Metadata {
    document.as_object().unwrap().clone()
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_reads_its_metadata() {
    let _outside = Outside::of_new_host();
    let mut spec = spec();
    // An empty allowlist does not affect the metadata service.
    spec.networks[0].reach = Some(Vec::new());
    let long = "x".repeat(60_000);
    spec.metadata = Some(metadata(&json!({ "name": "FIRST-NAME", "long": long })));
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{ANSWER_ONCE}; {OBEY}\""));
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    let guest = guest_address();
    wait_for_answer(guest);
    let output = ask(
        guest,
        &format!("{PREPARE}; {ASK_NAME} {PREPARE}; get /name"),
    );
    assert_eq!(output.matches("FIRST-NAME").count(), 2, "{output}");
    assert_eq!(output.matches("401 Unauthorized").count(), 1, "{output}");
    // The response has many segments, and the guest opens the TCP window while it reads.
    let count = "get /long | busybox tail -n 1 | busybox tr -d '\\n' | busybox wc -c";
    let output = ask(guest, &format!("{PREPARE}; {count}"));
    assert!(output.contains("60000"), "{output}");

    let other = metadata(&json!({ "name": "OTHER-NAME" }));
    vm.replace_metadata(other.clone()).unwrap();
    let output = ask(guest, &format!("{PREPARE}; get /name; get /long"));
    assert!(output.contains("OTHER-NAME"), "{output}");
    assert!(output.contains("404 Not Found"), "{output}");
    let too_long = metadata(&json!({ "long": long + &" ".repeat(6000) }));
    assert!(vm.replace_metadata(too_long).is_err());
    assert_eq!(vm.spec().metadata, Some(other));

    // A snapshot contains the metadata, and a restore can override it.
    let snapshot = save_paused(&mut vm, "metadata");
    drop(vm);
    let mut restored = restore_with(&snapshot, json!({ "name": "same" })).unwrap();
    assert_eq!(
        restored.spec().metadata.as_ref().unwrap()["name"],
        "OTHER-NAME"
    );
    drop(restored);
    // There must not be two guests with the same address.
    wait_until_nothing_is_left();
    let new = json!({ "metadata": { "name": "NEW-NAME" } });
    restored = restore_with(&snapshot, new).unwrap();
    restored.act(Action::Resume).unwrap();
    let output = ask(guest_address(), &format!("{PREPARE}; get /name"));
    assert!(output.contains("NEW-NAME"), "{output}");
}
