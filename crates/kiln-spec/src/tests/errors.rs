//! Tests of the errors for an invalid spec.

use kiln_error_codes::ErrorCode;
use proptest::prelude::*;

use super::*;

#[test]
fn an_error_contains_the_location_the_cause_and_the_fix() {
    let kernel = "boot.kernel = 'vmlinux'\n";
    for (toml, code, pointer, message, fix) in [
        (
            "disks = [{ path = 'a', readonly = true }]",
            ErrorCode::UnknownField,
            "/disks/0/readonly",
            "unknown field `disks[0].readonly`",
            Some("use `read_only`"),
        ),
        (
            "cpu.colour = 1",
            ErrorCode::UnknownField,
            "/cpu/colour",
            "unknown field `cpu.colour`",
            Some(
                "valid fields are `count`, `max`, `performance_counters`, `nested_virtualization`, `hyper_v`, `profile`",
            ),
        ),
        (
            "[cpu]\ncount = 1\nname = 'web'",
            ErrorCode::UnknownField,
            "/cpu/name",
            "unknown field `cpu.name`",
            Some("move `name` out of `cpu`; in TOML, write it before the first table header"),
        ),
        (
            "disks = [{ path = 'a' }, {}]",
            ErrorCode::MissingField,
            "/disks/1/path",
            "`disks[1].path` is missing",
            None,
        ),
        (
            "memory.size = 512",
            ErrorCode::InvalidValue,
            "/memory/size",
            "`memory.size`: `512` has no unit; write `512MiB`, for example",
            None,
        ),
        (
            "cpu.count = '2'",
            ErrorCode::InvalidValue,
            "/cpu/count",
            "`cpu.count`: expected an integer from 0 to 4294967295, found the string \"2\"",
            None,
        ),
        (
            "disks = [{ path = 'a', format = 'vdi' }]",
            ErrorCode::InvalidValue,
            "/disks/0/format",
            "`disks[0].format`: `vdi` is not one of `raw`, `qcow2`, `vhd`, `vhdx`, `vmdk`",
            None,
        ),
        (
            "serial.output = 1",
            ErrorCode::InvalidValue,
            "/serial/output",
            "`serial.output`: expected a string, found a number",
            None,
        ),
        (
            "vsock.host_ports.http = 'a'",
            ErrorCode::InvalidValue,
            "/vsock/host_ports/http",
            "`vsock.host_ports.http`: expected an integer from 0 to 4294967295, found the string \"http\"",
            None,
        ),
    ] {
        let error = check(&format!("{kernel}{toml}")).unwrap_err();
        let actual = (
            error.code(),
            error.pointer(),
            error.to_string(),
            error.fix(),
        );
        let expected = (
            code,
            pointer.to_owned(),
            message.to_owned(),
            fix.map(str::to_owned),
        );
        assert_eq!(actual, expected);
    }
}

#[test]
fn errors_do_not_contain_rust_terms() {
    for toml in [
        "name = 1",
        "boot = 1",
        "boot.kernel = 1",
        "cpu = 'a'",
        "cpu.count = 1.5",
        "cpu.count = -1",
        "cpu.count = 5000000000",
        "lifecycle.shutdown_timeout_ms = 0",
        "lifecycle.shutdown_timeout_ms = 'a'",
        "lifecycle.deadline.after_ms = 0",
        "cpu.performance_counters = 'yes'",
        "memory.size = true",
        "disks = 'a'",
        "disks = [1]",
        "networks = [{ tap = 'a', mac = 1 }]",
        "vsock.host_ports = 'a'",
        "serial.output = []",
    ] {
        let message = VmSpec::from_toml(toml).unwrap_err().to_string();
        for word in [
            "u32",
            "struct",
            "Spec",
            "path string",
            "sequence",
            "map",
            "boolean",
        ] {
            assert!(!message.contains(word), "{message}");
        }
    }
}

#[test]
fn a_syntax_error_contains_the_line_number() {
    let error = VmSpec::from_toml("name = 'web'\nboot:\n").unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidSpecSyntax);
    // One line, because the command line escapes the others.
    let expected = "invalid syntax: key with no value, expected `=` at line 2 column 6";
    assert_eq!(error.to_string(), expected);
    let error = VmSpec::from_json("{\n\"name\": }").unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidSpecSyntax);
    assert!(error.to_string().contains("line 2"), "{error}");
}

/// Generates arbitrary JSON values that contain some valid field names.
fn any_json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        "[a-z0-9:]{0,8}|1GiB|raw|file".prop_map(Value::from),
    ];
    let name = "name|boot|kernel|cpu|count|memory|size|disks|path|format|networks|tap|mac|vsock|cid|host_ports|serial|output|[0-9]{1,3}|[a-z/~]{1,4}";
    leaf.prop_recursive(4, 32, 4, move |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::btree_map(name, inner, 0..6).prop_map(|fields| json!(fields)),
        ]
    })
}

proptest! {
    /// The location in an error always exists in the document, unless a field is missing.
    #[test]
    fn the_location_of_an_error_exists(value in any_json()) {
        if let Err(error) = VmSpec::from_value(value.clone()) {
            let is_there = value.pointer(&error.pointer()).is_some();
            prop_assert!(is_there || error.code() == ErrorCode::MissingField, "{}", error);
        }
    }

    #[test]
    fn no_input_causes_a_panic(text: String) {
        let _ = VmSpec::from_toml(&text);
        let _ = VmSpec::from_json(&text);
    }
}
