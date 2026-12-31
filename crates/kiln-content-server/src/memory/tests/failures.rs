//! Tests of disconnects, errors and violations of the protocol.

use std::sync::mpsc::channel;

use proptest::collection::vec;
use proptest::prelude::*;

use super::*;
use crate::gate::LIMIT;

/// Connects a VM to a server that opens its memory with this function.
fn connect_with(
    open: impl Fn(&Vm, &Cancellation) -> Result<Memory, SourceError> + Send + Sync + 'static,
) -> SimulatedVm<ServerMessage> {
    let stop = Cancellation::new().unwrap();
    SimulatedVm::connect(move |socket| Server::new(open).serve_connection(socket, &stop))
}

/// Checks that a VM which sends these messages is told this reason, and that the server returns it.
fn check_failure(vm: &SimulatedVm<ServerMessage>, messages: &[&str], reason: &str) {
    for message in messages {
        vm.say(message);
    }
    let mut answer = vm.hear();
    if matches!(answer, ServerMessage::Welcome { .. }) {
        answer = vm.hear();
    }
    let ServerMessage::Failed(failure) = answer else {
        unreachable!("{answer:?} instead of {reason}");
    };
    assert!(failure.message.contains(reason), "{}", failure.message);
    assert!(vm.hear_or_end().is_none());
    let error = vm.end().unwrap_err().to_string();
    assert!(error.contains(reason), "{error}");
}

#[test]
fn a_disconnect_ends_the_fetches() {
    let (source, starts) = gated();
    let vm = connect(Memory::new(2 * PAGE_SIZE, PAGE_SIZE, source).unwrap());
    greet(&vm, 2, 64);
    vm.want(0, PAGE_SIZE);
    starts.recv_timeout(LIMIT).unwrap();
    vm.disconnect();
    vm.end().unwrap();
}

#[test]
fn a_disconnect_ends_the_opening() {
    let vm = connect_with(|vm, cancellation| {
        assert_eq!((vm.snapshot.as_str(), vm.memory_bytes), ("5f", 8192));
        assert!(cancellation.wait(LIMIT));
        Err("cancelled".into())
    });
    vm.say(HELLO);
    vm.disconnect();
    vm.end().unwrap();
}

#[test]
fn a_vm_hears_why_its_memory_cannot_be_opened() {
    let vm = connect_with(|_, _| Err("the store is gone".into()));
    check_failure(&vm, &[HELLO], "the store is gone");
    let vm = connect_with(|_, _| Ok(memory(3, Numbered::default())));
    check_failure(&vm, &[HELLO], "12288 bytes, but the VM has 8192 bytes");
    let vm = connect_with(|_, _| unreachable!());
    check_failure(&vm, &[HELLO], "a function of the server panicked");
    // The message would exceed the maximum size.
    let vm = connect_with(|_, _| Err("é".repeat(100_000).into()));
    check_failure(&vm, &[HELLO], &"é".repeat(500));
}

#[test]
fn a_vm_hears_why_a_chunk_is_missing() {
    let check = |fetch: fn() -> Result<Chunk, SourceError>, reason| {
        let memory = memory(2, Fetching(move |_, _: &_| fetch()));
        let vm = connect(memory.with_ahead(vec![1]).unwrap());
        check_failure(&vm, &[HELLO], reason);
    };
    check(|| Err("gone".into()), "chunk 1: gone");
    check(
        || Ok(Chunk::bytes(vec![1])),
        "chunk 1 has 1 bytes instead of 4096",
    );
    check(
        || unreachable!(),
        "chunk 1: a function of the server panicked",
    );
}

/// A memory whose functions panic for the chunk 1.
struct Panicking {
    /// Whether the chunk is known to contain zeros.
    checks_zeros: bool,
}

impl MemorySource for Panicking {
    fn fetch(&self, chunk: u64, _: &Cancellation) -> Result<Chunk, SourceError> {
        Ok(Chunk::bytes(page(chunk)))
    }

    fn is_zero(&self, chunk: u64) -> bool {
        assert!(chunk != 1 || !self.checks_zeros);
        false
    }

    fn waited(&self, chunk: u64) {
        assert_ne!(chunk, 1);
    }
}

#[test]
fn a_vm_hears_about_each_panic() {
    let reason = "chunk 1: a function of the server panicked";
    let want = r#"{"want":{"position":4096,"size":4096}}"#;
    for (checks_zeros, messages) in [(true, vec![HELLO]), (false, vec![HELLO, want])] {
        let vm = connect(memory(2, Panicking { checks_zeros }));
        check_failure(&vm, &messages, reason);
    }
}

#[test]
fn a_violation_of_the_protocol_ends_the_connection() {
    let hello = |fields: &str| {
        let sizes = r#""snapshot":"5f","page_bytes":4096,"piece_bytes":2097152"#;
        format!(r#"{{"hello":{{{sizes},{fields}}}}}"#)
    };
    let later = hello(r#""versions":[3],"memory_bytes":8192,"window":1"#);
    let returning = hello(r#""versions":[2],"memory_bytes":8192,"window":1"#);
    let closed = hello(r#""versions":[1],"memory_bytes":8192,"window":0"#);
    let uneven = hello(r#""versions":[1],"memory_bytes":8193,"window":1"#);
    let empty = hello(r#""versions":[1],"memory_bytes":0,"window":1"#);
    let long = format!(r#"{{"complete":"{}"}}"#, "o".repeat(64 << 10));
    let far = r#"{"soon":{"ranges":[{"position":4096,"size":18446744073709547520}]}}"#;
    for (messages, reason) in [
        (vec![r#"{"complete":{}}"#], "not `hello`"),
        (
            vec![r#"{"failed":{"message":"no\u001b memory"}}"#],
            "failed: no  memory",
        ),
        (vec![&later], "does not support version 2"),
        (vec![&returning], "its memory has no identity"),
        (vec![&closed], "accepts no `provide`"),
        (vec![&uneven], "invalid memory size of 8193 bytes"),
        (vec![&empty], "invalid memory size of 0 bytes"),
        (vec!["hello"], "invalid message"),
        (
            vec![r#"{"complete":{},"taken":{"id":1}}"#],
            "invalid message",
        ),
        (vec![r#"{"goodbye":{}}"#], "unknown variant"),
        (vec![HELLO, &long], "exceeds the maximum size"),
        (vec![HELLO, HELLO], "second `hello`"),
        (vec![HELLO, r#"{"taken":{"id":9}}"#], "unknown offer 9"),
        (
            vec![HELLO, r#"{"want":{"position":0,"size":2048}}"#],
            "2048 bytes at 0 is invalid",
        ),
        (
            vec![HELLO, r#"{"want":{"position":8192,"size":4096}}"#],
            "4096 bytes at 8192 is invalid",
        ),
        (vec![HELLO, far], "at 4096 is invalid"),
        (
            vec![HELLO, r#"{"present":{"ranges":[{"position":0,"size":1}]}}"#],
            "1 bytes at 0 is invalid",
        ),
        (
            vec![HELLO, r#"{"failed":{"message":"no memory"}}"#],
            "Kiln failed: no memory",
        ),
    ] {
        check_failure(&connect(memory(2, Numbered::default())), &messages, reason);
    }
}

#[test]
fn a_server_that_stops_tells_the_vm() {
    let stop = Cancellation::new().unwrap();
    let vm = connect_until(memory(2, Numbered::default()), &stop);
    greet(&vm, 2, 64);
    stop.cancel();
    check_failure(&vm, &[], "the server is stopping");
}

#[test]
fn a_vm_with_an_identity_returns_after_a_stop() {
    let hello = HELLO.replace("[1]", "[1,2]");
    let end_without_message = |vm: &SimulatedVm<ServerMessage>, stop: &Cancellation| {
        stop.cancel();
        assert!(vm.hear_or_end().is_none());
        assert!(matches!(vm.end(), Err(ServerError::Stopped)));
    };
    let stop = Cancellation::new().unwrap();
    let named = memory(2, Numbered::default()).with_identity("5f").unwrap();
    let vm = connect_until(named.clone(), &stop);
    vm.say(&hello);
    let welcome = ServerMessage::Welcome {
        version: 2,
        memory: Some(MemoryIdentity {
            memory_bytes: 8192,
            identity: "5f".to_owned(),
        }),
    };
    assert_eq!(vm.hear(), welcome);
    end_without_message(&vm, &stop);

    // Kiln 1.0 supports only the first version.
    let stop = Cancellation::new().unwrap();
    let vm = connect_until(named, &stop);
    vm.say(HELLO);
    assert_eq!(vm.hear(), FIRST_WELCOME);
    stop.cancel();
    check_failure(&vm, &[], "the server is stopping");

    // The next server can also stop before it has opened the memory.
    let stop = Cancellation::new().unwrap();
    let (sender, opening) = channel();
    let open = move |_: &Vm, cancellation: &Cancellation| {
        sender.send(()).unwrap();
        assert!(cancellation.wait(LIMIT));
        Err("cancelled".into())
    };
    let vm = {
        let stop = stop.clone();
        SimulatedVm::connect(move |socket| Server::new(open).serve_connection(socket, &stop))
    };
    vm.say(&hello);
    opening.recv_timeout(LIMIT).unwrap();
    end_without_message(&vm, &stop);
}

#[test]
fn a_vm_returns_after_a_stop_before_its_first_message() {
    let stop = Cancellation::new().unwrap();
    let vm = connect_until(memory(2, Numbered::default()), &stop);
    vm.hear_nothing();
    stop.cancel();
    assert!(vm.hear_or_end().is_none());
    assert!(matches!(vm.end(), Err(ServerError::Stopped)));
}

#[test]
fn an_error_is_final_for_a_vm_with_an_identity() {
    let source = Fetching(|_, _: &_| Err("the chunk is gone".into()));
    let vm = connect(memory(2, source).with_identity("5f").unwrap());
    let hello = HELLO.replace("[1]", "[1,2]");
    let want = r#"{"want":{"position":0,"size":4096}}"#;
    check_failure(&vm, &[&hello, want], "chunk 0: the chunk is gone");
}

#[test]
fn invalid_memories_are_refused() {
    let new = |size, chunk_size| Memory::new(size, chunk_size, Arc::new(Numbered::default()));
    let error = |size, chunk_size| new(size, chunk_size).unwrap_err();
    assert_eq!(error(0, 4096), InvalidMemory::Size(0));
    assert_eq!(error(4097, 4096), InvalidMemory::Size(4097));
    assert_eq!(error(4096, 0), InvalidMemory::ChunkSize(0));
    assert_eq!(error(4096, 512), InvalidMemory::ChunkSize(512));
    let size = u64::MAX - 4095;
    assert_eq!(error(size, 4096), InvalidMemory::Count(size / 4096));
    let ahead = new(8192, 4096).unwrap().with_ahead(vec![1, 2]);
    let expected = InvalidMemory::Ahead { chunk: 2, count: 2 };
    assert_eq!(ahead.unwrap_err(), expected);
    assert_eq!(new(4096, u64::MAX - 4095).unwrap().count(), 1);
    for (identity, size) in [("", 0), (&"5".repeat(257), 257)] {
        let named = new(8192, 4096).unwrap().with_identity(identity);
        assert_eq!(named.unwrap_err(), InvalidMemory::Identity(size));
    }
}

/// Returns messages of which many are almost valid.
fn messages() -> impl Strategy<Value = String> {
    let number = prop_oneof![
        0_u64..10,
        (0_u64..10).prop_map(|page| page * 4096),
        any::<u64>()
    ];
    let part = (number.clone(), number.clone())
        .prop_map(|(position, size)| format!(r#"{{"position":{position},"size":{size}}}"#));
    prop_oneof![
        part.clone()
            .prop_map(|part| format!(r#"{{"want":{part}}}"#)),
        vec(part.clone(), 0..4)
            .prop_map(|ranges| { format!(r#"{{"soon":{{"ranges":[{}]}}}}"#, ranges.join(",")) }),
        vec(part, 0..4)
            .prop_map(|ranges| { format!(r#"{{"present":{{"ranges":[{}]}}}}"#, ranges.join(",")) }),
        number.prop_map(|id| format!(r#"{{"taken":{{"id":{id}}}}}"#)),
        Just(HELLO.to_owned()),
        Just(r#"{"complete":{}}"#.to_owned()),
        ".{0,20}",
    ]
}

proptest! {
    #[test]
    fn no_message_causes_a_panic(messages in vec(messages(), 0..12), greets in any::<bool>()) {
        let vm = connect(memory(2, Numbered::default()));
        if greets {
            vm.say(HELLO);
        }
        for message in messages {
            vm.say(message);
        }
        vm.disconnect();
        while vm.hear_or_end().is_some() {}
        // After a panic, there is no result.
        let _ = vm.end();
    }
}
