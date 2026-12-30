//! Tests of the messages against their documentation.

use serde_json::Value;

use super::*;

/// Returns the example messages in a section of the documentation.
fn examples(part: &str) -> Vec<&str> {
    let lines = part.lines().filter(|line| line.starts_with("{\""));
    lines.collect()
}

#[test]
fn the_page_shows_every_message_as_it_is() {
    let page = include_str!("../../../docs/memory-server-protocol.md");
    let (_, page) = page.split_once("\n### From Kiln\n").unwrap();
    let (kiln, page) = page.split_once("\n### From the server\n").unwrap();
    let (server, both) = page.split_once("\n### From both\n").unwrap();
    let mut names = Vec::new();
    let mut check = |example: &str, again: Vec<u8>| {
        let shown: Value = serde_json::from_str(example).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&again).unwrap(), shown);
        names.push(shown.as_object().unwrap().keys().next().unwrap().clone());
    };
    for example in examples(kiln).into_iter().chain(examples(both)) {
        let message = serde_json::from_str::<KilnMessage>(example).unwrap();
        check(example, serde_json::to_vec(&message).unwrap());
        if let KilnMessage::Hello {
            versions,
            page_bytes,
            piece_bytes,
            window,
            ..
        } = message
        {
            assert_eq!(versions, VERSIONS);
            let constants = (page_bytes, piece_bytes, window);
            assert_eq!(constants, (PAGE_SIZE, PIECE_SIZE, WINDOW));
        }
    }
    for example in examples(server).into_iter().chain(examples(both)) {
        let message = serde_json::from_str::<ServerMessage>(example).unwrap();
        check(example, serde_json::to_vec(&message).unwrap());
    }
    let all = [
        "hello", "want", "soon", "taken", "present", "complete", "failed", "welcome", "welcome",
        "provide", "zeros", "failed",
    ];
    assert_eq!(names, all);
}

#[test]
fn fields_can_be_added_but_not_messages() {
    let read = serde_json::from_str::<ServerMessage>;
    let first = ServerMessage::Welcome {
        version: 1,
        memory: None,
    };
    let welcome = read(r#"{"welcome":{"version":1,"name":"store"}}"#).unwrap();
    assert_eq!(welcome, first);
    // Kiln 1.0 sends and expects exactly this message.
    let sent = serde_json::to_string(&first).unwrap();
    assert_eq!(sent, r#"{"welcome":{"version":1}}"#);
    for wrong in [
        "",
        "{}",
        "[]",
        r#"{"welcome":{}}"#,
        r#"{"hello":{"versions":[1]}}"#,
        r#"{"zeros":{"position":-1,"size":4096}}"#,
        r#"{"zeros":{"position":0,"size":4096},"welcome":{"version":1}}"#,
    ] {
        assert!(read(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn an_identity_is_complete_or_missing() {
    let identity = |fields: &str| {
        let message = format!(r#"{{"welcome":{{"version":2{fields}}}}}"#);
        match serde_json::from_str(&message).unwrap() {
            ServerMessage::Welcome { version: 2, memory } => memory,
            other => unreachable!("{other:?}"),
        }
    };
    let complete = identity(r#","memory_bytes":4096,"identity":"5f","later":1"#).unwrap();
    assert_eq!(
        (complete.memory_bytes, complete.identity.as_str()),
        (4096, "5f")
    );
    for incomplete in [
        "",
        r#","identity":"5f""#,
        r#","memory_bytes":4096"#,
        r#","memory_bytes":-1,"identity":"5f""#,
        r#","memory_bytes":4096,"identity":null"#,
    ] {
        assert_eq!(identity(incomplete), None, "{incomplete}");
    }
    // The limit of 256 applies to the bytes of a name, and not to its characters.
    let longest = "é".repeat(128);
    let names = ["", "5", &longest, &format!("{longest}a")];
    let are_valid = names.map(MemoryIdentity::is_valid_name);
    assert_eq!(are_valid, [false, true, true, false]);
}

#[test]
fn a_part_is_whole_pages_of_the_memory() {
    let positions = |position, size| Part { position, size }.positions(5 * PAGE_SIZE);
    assert_eq!(positions(PAGE_SIZE, 4 * PAGE_SIZE), Some(4096..20480));
    assert_eq!(positions(PAGE_SIZE, 5 * PAGE_SIZE), None);
    assert_eq!(positions(PAGE_SIZE, 0), None);
    assert_eq!(positions(1, PAGE_SIZE), None);
    assert_eq!(positions(0, 1), None);
    assert_eq!(positions(u64::MAX - 4095, PAGE_SIZE), None);
}
