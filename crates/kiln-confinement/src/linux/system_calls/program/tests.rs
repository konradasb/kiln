//! Tests of the filter programs, in an interpreter for their instructions.

use proptest::prelude::*;

use super::super::of;
use super::*;
use crate::ThreadKind;

/// All kinds of threads.
const KINDS: [ThreadKind; 17] = [
    ThreadKind::Vcpu,
    ThreadKind::PassthroughVcpu,
    ThreadKind::Worker,
    ThreadKind::DeviceClient,
    ThreadKind::Loader,
    ThreadKind::Pager,
    ThreadKind::Control,
    ThreadKind::HotplugControl,
    ThreadKind::ForkingControl,
    ThreadKind::RingServer,
    ThreadKind::Gateway,
    ThreadKind::FileServer,
    ThreadKind::ForkingFileServer,
    ThreadKind::FileServerStarter,
    ThreadKind::TraceExporter,
    ThreadKind::ImageConverter,
    ThreadKind::ImageDownloader,
];

/// A system call.
#[derive(Clone, Copy, Debug)]
struct Call {
    /// The architecture.
    architecture: u32,
    /// The number.
    number: u32,
    /// The arguments.
    arguments: [u32; 6],
}

impl Call {
    /// Returns the word at an offset in `struct seccomp_data`. The upper halves of the arguments
    /// have a value that no rule may consider.
    fn word(&self, offset: u32) -> u32 {
        match offset {
            NUMBER => self.number,
            ARCHITECTURE_OF_CALL => self.architecture,
            _ => {
                let word = usize::try_from(offset.checked_sub(ARGUMENTS).unwrap() / 4).unwrap();
                assert_eq!(
                    word % 2,
                    0,
                    "the program reads the upper half of an argument"
                );
                self.arguments[word / 2]
            }
        }
    }
}

/// Runs a program. Returns whether it allows the call, and the number of executed instructions.
fn run(program: &[sock_filter], call: &Call) -> (bool, usize) {
    let (decision, count) = decision(program, call);
    let is_allowed = decision == libc::SECCOMP_RET_ALLOW;
    assert!(is_allowed || decision == libc::SECCOMP_RET_KILL_PROCESS);
    (is_allowed, count)
}

/// Runs a program. Returns its decision, and the number of executed instructions.
fn decision(program: &[sock_filter], call: &Call) -> (u32, usize) {
    let (mut position, mut loaded, mut count) = (0, 0, 0);
    loop {
        let instruction = &program[position];
        position += 1;
        count += 1;
        let is_true = match instruction.code {
            LOAD => {
                loaded = call.word(instruction.k);
                continue;
            }
            JUMP => {
                position += usize::try_from(instruction.k).unwrap();
                continue;
            }
            RETURN => return (instruction.k, count),
            IS_EQUAL => loaded == instruction.k,
            IS_AT_LEAST => loaded >= instruction.k,
            HAS_ANY_BIT => loaded & instruction.k != 0,
            code => unreachable!("instruction {code:#x}"),
        };
        let distance = if is_true {
            instruction.jt
        } else {
            instruction.jf
        };
        position += usize::from(distance);
    }
}

/// Returns whether the rules allow a call.
fn is_allowed(rules: &Rules, call: &Call) -> bool {
    let argument =
        |argument: Argument| call.arguments[usize::try_from(argument.position()).unwrap()];
    let Some(conditions) = rules.get(&call.number.into()) else {
        return false;
    };
    let is_true = |condition: &Condition| match condition {
        Condition::IsOneOf(position, values) => values.contains(&argument(*position)),
        Condition::HasNoneOf(position, bits) => argument(*position) & bits == 0,
        Condition::AreAll(values) => values
            .iter()
            .all(|(position, value)| argument(*position) == *value),
    };
    call.architecture == ARCHITECTURE && (conditions.is_empty() || conditions.iter().any(is_true))
}

/// Returns the values that a program could confuse with others.
fn interesting_values(rules: &Rules) -> Vec<u32> {
    let mut values = vec![0, 1, u32::MAX];
    for condition in rules.values().flatten() {
        match condition {
            Condition::IsOneOf(_, some) => values.extend(some),
            Condition::HasNoneOf(_, bits) => values.extend([*bits, !bits]),
            Condition::AreAll(some) => values.extend(some.iter().map(|(_, value)| value)),
        }
    }
    let neighbours = values
        .iter()
        .flat_map(|value| [value.wrapping_sub(1), value.wrapping_add(1)]);
    let neighbours: Vec<_> = neighbours.collect();
    values.extend(neighbours);
    values
}

#[test]
fn the_program_of_each_kind_of_thread_decides_as_its_rules() {
    for kind in KINDS {
        let rules = of(kind);
        let program = compile(&rules, None).unwrap();
        // The bit for calls of the x32 ABI is far above the other numbers.
        let numbers = (0..1024).chain([0x4000_0000, 0x4000_0001, u32::MAX]);
        for number in numbers {
            let values = if rules
                .get(&number.into())
                .is_some_and(|conditions| !conditions.is_empty())
            {
                interesting_values(&rules)
            } else {
                vec![0, u32::MAX]
            };
            for value in values {
                for position in 0..3 {
                    let mut arguments = [u32::MAX; 6];
                    arguments[position] = value;
                    let call = Call {
                        architecture: ARCHITECTURE,
                        number,
                        arguments,
                    };
                    assert_eq!(
                        run(&program, &call).0,
                        is_allowed(&rules, &call),
                        "{kind:?} {call:x?}"
                    );
                    let foreign = Call {
                        architecture: ARCHITECTURE ^ 0x8000_0000,
                        ..call
                    };
                    assert!(!run(&program, &foreign).0);
                }
            }
        }
    }
}

/// Returns the decision of a program for a system call without conditions.
fn decision_for(program: &[sock_filter], number: c_long) -> u32 {
    let call = Call {
        architecture: ARCHITECTURE,
        number: number.try_into().unwrap(),
        arguments: [0; 6],
    };
    decision(program, &call).0
}

#[test]
fn only_the_trapped_call_is_passed_on() {
    let rules = of(ThreadKind::HotplugControl);
    let program = compile(&rules, Some(libc::SYS_io_uring_setup)).unwrap();
    for number in 0..1024 {
        let is_trapped = decision_for(&program, number) == libc::SECCOMP_RET_USER_NOTIF;
        assert_eq!(is_trapped, number == libc::SYS_io_uring_setup, "{number}");
    }
    let program = compile(&rules, None).unwrap();
    let decision = decision_for(&program, libc::SYS_io_uring_setup);
    assert_eq!(decision, libc::SECCOMP_RET_KILL_PROCESS);
}

#[test]
fn only_processes_of_forkable_vms_and_the_starter_fork() {
    let flags = libc::SIGCHLD.cast_unsigned();
    let calls = [
        #[cfg(target_arch = "x86_64")]
        libc::SYS_fork,
        libc::SYS_clone,
    ];
    for kind in KINDS {
        let program = compile(&of(kind), None).unwrap();
        let forks = [
            ThreadKind::ForkingControl,
            ThreadKind::ForkingFileServer,
            ThreadKind::FileServerStarter,
        ];
        for number in calls {
            let call = Call {
                architecture: ARCHITECTURE,
                number: u32::try_from(number).unwrap(),
                arguments: [flags, 0, 0, 0, 0, 0],
            };
            assert_eq!(run(&program, &call).0, forks.contains(&kind), "{kind:?}");
        }
    }
}

/// A VM process has passed the sockets of its file servers, and could otherwise remove their
/// timeouts.
#[test]
fn only_file_servers_and_downloads_set_socket_options() {
    let servers = [
        ThreadKind::FileServer,
        ThreadKind::ForkingFileServer,
        ThreadKind::FileServerStarter,
    ];
    for kind in KINDS {
        let program = compile(&of(kind), None).unwrap();
        let is_allowed = |level: i32, option: i32| {
            let call = Call {
                architecture: ARCHITECTURE,
                number: u32::try_from(libc::SYS_setsockopt).unwrap(),
                arguments: [3, level, option, 0, 0, 0].map(i32::cast_unsigned),
            };
            run(&program, &call).0
        };
        let is_server = servers.contains(&kind);
        let is_download = kind == ThreadKind::ImageDownloader;
        for timeout in [libc::SO_RCVTIMEO, libc::SO_SNDTIMEO] {
            let is_expected = is_server || is_download;
            assert_eq!(
                is_allowed(libc::SOL_SOCKET, timeout),
                is_expected,
                "{kind:?}"
            );
            assert_eq!(
                is_allowed(libc::IPPROTO_TCP, timeout),
                is_download,
                "{kind:?}"
            );
        }
        let others = is_allowed(libc::SOL_SOCKET, libc::SO_SNDBUF);
        assert_eq!(others, is_download, "{kind:?}");
    }
}

#[test]
fn a_trace_exporter_creates_only_stream_sockets() {
    let program = compile(&of(ThreadKind::TraceExporter), None).unwrap();
    let flags = libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK;
    let is_allowed = |family: i32, kind: i32| {
        let mut arguments = [0; 6];
        arguments[..2].copy_from_slice(&[family, kind | flags].map(i32::cast_unsigned));
        let call = Call {
            architecture: ARCHITECTURE,
            number: u32::try_from(libc::SYS_socket).unwrap(),
            arguments,
        };
        run(&program, &call).0
    };
    for family in [libc::AF_UNIX, libc::AF_INET, libc::AF_INET6] {
        assert!(is_allowed(family, libc::SOCK_STREAM));
        assert!(!is_allowed(family, libc::SOCK_DGRAM));
        assert!(!is_allowed(family, libc::SOCK_RAW));
    }
    for family in [libc::AF_NETLINK, libc::AF_PACKET, libc::AF_VSOCK] {
        assert!(!is_allowed(family, libc::SOCK_STREAM));
    }
}

/// The file servers inherit the filter of the starter, and could not extend it.
#[test]
fn a_file_server_starter_can_do_all_that_a_file_server_can() {
    let starter = of(ThreadKind::FileServerStarter);
    let servers = [ThreadKind::FileServer, ThreadKind::ForkingFileServer];
    for (call, conditions) in servers.into_iter().flat_map(of) {
        let of_starter = starter.get(&call).unwrap();
        let is_included = of_starter.is_empty()
            || !conditions.is_empty()
                && conditions.iter().all(|condition| {
                    let mut others = of_starter.iter();
                    others.any(|other| format!("{other:?}") == format!("{condition:?}"))
                });
        assert!(is_included, "system call {call}");
    }
}

/// Linux runs a new filter for each of its about 460 system call numbers.
#[test]
fn the_decision_without_arguments_is_short() {
    for kind in KINDS {
        let rules = of(kind);
        let program = compile(&rules, None).unwrap();
        let has_conditions = |number: &u32| {
            let conditions = rules.get(&(*number).into());
            conditions.is_some_and(|conditions| !conditions.is_empty())
        };
        let steps = (0..512)
            .filter(|number| !has_conditions(number))
            .map(|number| {
                let call = Call {
                    architecture: ARCHITECTURE,
                    number,
                    arguments: [0; 6],
                };
                run(&program, &call).1
            });
        let most = steps.max().unwrap();
        println!(
            "{kind:?}: {} instructions, at most {most} per call",
            program.len()
        );
        assert!(most <= 12, "{kind:?}: {most} steps");
    }
}

/// Landlock would not restrict the ports of such a socket.
#[test]
fn only_plain_tcp_sockets_can_leave_the_host() {
    let stream = libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK;
    for kind in [ThreadKind::TraceExporter, ThreadKind::ImageDownloader] {
        for family in [libc::AF_INET, libc::AF_INET6] {
            let is_allowed_with = |protocol: i32| {
                let arguments = [family, stream, protocol, 0, 0, 0].map(i32::cast_unsigned);
                let number = u32::try_from(libc::SYS_socket).unwrap();
                let architecture = ARCHITECTURE;
                let call = Call {
                    architecture,
                    number,
                    arguments,
                };
                is_allowed(&of(kind), &call)
            };
            assert!(is_allowed_with(0), "{kind:?}");
            assert!(!is_allowed_with(libc::IPPROTO_MPTCP), "{kind:?}");
        }
    }
}

/// Returns arbitrary conditions with small values, so that calls often fulfil them.
fn conditions() -> impl Strategy<Value = Vec<Condition>> {
    let argument =
        || prop::sample::select(vec![Argument::First, Argument::Second, Argument::Third]);
    let values = prop::collection::vec(0_u32..8, 1..60);
    let condition = prop_oneof![
        (argument(), values).prop_map(|(argument, values)| Condition::IsOneOf(argument, values)),
        (argument(), 1_u32..8).prop_map(|(argument, bits)| Condition::HasNoneOf(argument, bits)),
        prop::collection::vec((argument(), 0_u32..8), 1..4).prop_map(Condition::AreAll),
    ];
    prop::collection::vec(condition, 0..4)
}

proptest! {
    #[test]
    fn a_program_decides_as_its_rules(
        rules in prop::collection::btree_map(prop_oneof![0_i64..40, Just(i64::from(u32::MAX))], conditions(), 0..30),
        arguments in prop::array::uniform3(0_u32..9),
    ) {
        let program = compile(&rules, None).unwrap();
        for number in (0..42).chain([u32::MAX - 1, u32::MAX]) {
            let [first, second, third] = arguments;
            let call = Call { architecture: ARCHITECTURE, number, arguments: [first, second, third, 0, 0, 0] };
            prop_assert_eq!(run(&program, &call).0, is_allowed(&rules, &call), "{:?}", call);
        }
    }
}

#[test]
fn a_rule_with_too_many_values_is_an_error() {
    let values = (0..300).collect();
    let rules = Rules::from([(1, vec![Condition::IsOneOf(Argument::First, values)])]);
    assert!(matches!(
        compile(&rules, None),
        Err(ConfinementError::TooLong)
    ));
}

/// The numbers differ on aarch64, which lacks some system calls.
#[test]
#[cfg(target_arch = "x86_64")]
fn the_readme_has_the_number_of_system_calls_of_each_kind() {
    let readme = include_str!("../../../../README.md");
    let rows: Vec<Vec<&str>> = readme
        .lines()
        .map(|line| line.split('|').collect())
        .collect();
    let differences = KINDS.into_iter().filter_map(|kind| {
        let name = format!(" `{kind:?}` ");
        let row = rows.iter().find(|row| row.get(1) == Some(&&*name))?;
        let number = of(kind).len().to_string();
        (row[3].trim() != number).then(|| (row[1], number))
    });
    assert_eq!(differences.collect::<Vec<_>>(), []);
}
