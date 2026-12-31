//! Tests with a simulated guest that sends given messages.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::{env, fs, process, thread};

use kiln_agent_protocol::Control;
use kiln_test_files::TestDirectory;
use kiln_test_files::unused_path;

use super::*;

/// Runs a client against a guest that replies to the first request with `answers`. Returns the
/// result of the client and the messages that it sent.
fn run_client<T>(
    answers: Vec<FromGuest>,
    client: impl FnOnce(&GuestAgent) -> T,
) -> (T, Vec<FromHost>) {
    let socket = unused_path("sdk-agent");
    let listener = UnixListener::bind(&socket).unwrap();
    let guest = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "connect 1023\n");
        (&stream).write_all(b"connected\n").unwrap();
        let mut messages = vec![FromHost::read(&mut reader).unwrap().unwrap()];
        for answer in answers {
            // The client leaves early if it refuses an answer.
            if answer.write(&mut &stream).is_err() {
                break;
            }
        }
        let _ = stream.shutdown(std::net::Shutdown::Write);
        while let Ok(Some(message)) = FromHost::read(&mut reader) {
            messages.push(message);
        }
        messages
    });
    let result = client(&GuestAgent::new(&socket));
    fs::remove_file(socket).unwrap();
    (result, guest.join().unwrap())
}

fn entry(path: &[&str], kind: EntryKind) -> FromGuest {
    let path = path.iter().map(|name| (*name).to_owned()).collect();
    let mode = 0o600;
    FromGuest::Entry(Entry { path, kind, mode })
}

#[test]
fn a_command_result_has_both_outputs_and_the_ending() {
    let command = Command {
        program: "ls".to_owned(),
        ..Command::default()
    };
    let answers = vec![
        FromGuest::Output(b"one ".to_vec()),
        FromGuest::ErrorOutput(b"trouble".to_vec()),
        FromGuest::Output(b"two".to_vec()),
        FromGuest::Ended(Ending::Exited(3)),
    ];
    let (result, said) = run_client(answers, |agent| agent.run(&command));
    let result = result.unwrap();
    assert_eq!(result.output, b"one two");
    assert_eq!(result.error_output, b"trouble");
    assert_eq!(result.ending, Ending::Exited(3));
    let expected = [
        FromHost::Request(Request::Run(command)),
        FromHost::Input(Vec::new()),
    ];
    assert_eq!(said, expected);
}

#[test]
fn the_collected_output_is_limited() {
    let answers = || {
        vec![
            FromGuest::Output(b"123456".to_vec()),
            FromGuest::ErrorOutput(b"1234".to_vec()),
            FromGuest::Ended(Ending::Exited(0)),
        ]
    };
    let run = |bytes| {
        let limit = ByteSize::from_bytes(bytes);
        let client = |agent: &GuestAgent| {
            let agent = agent.clone().with_max_output(limit);
            agent.run(&Command::default())
        };
        run_client(answers(), client).0
    };
    assert_eq!(run(10).unwrap().error_output, b"1234");
    let error = run(9).unwrap_err();
    let AgentError::OutputTooLarge {
        max_output,
        output,
        error_output,
    } = error
    else {
        panic!("{error}");
    };
    assert_eq!(max_output, ByteSize::from_bytes(9));
    assert_eq!((&*output, &*error_output), (&b"123456"[..], &b"123"[..]));
}

#[test]
fn a_refusal_and_a_closed_connection_are_errors() {
    let refusal = Refusal {
        reason: Reason::NotFound,
        message: "no such program".to_owned(),
    };
    let answers = vec![FromGuest::Refused(refusal.clone())];
    let (result, _) = run_client(answers, |agent| agent.run(&Command::default()));
    assert!(matches!(result, Err(AgentError::Refused(reason)) if reason == refusal));
    let (result, _) = run_client(Vec::new(), |agent| agent.run(&Command::default()));
    assert!(matches!(result, Err(AgentError::UnexpectedMessage)));
}

#[test]
fn a_client_attaches_to_a_running_program() {
    let program = AttachedProgram {
        has_terminal: false,
        accepts_input: true,
    };
    let answers = vec![
        FromGuest::Attached(program),
        FromGuest::Output(b"text".to_vec()),
    ];
    let ((attached, event), said) = run_client(answers, |agent| {
        let (attached, running) = agent.attach_running(None).unwrap();
        (attached, running.next_event().unwrap())
    });
    assert_eq!(attached, program);
    assert_eq!(event, CommandEvent::Output(b"text".to_vec()));
    let request = Request::AttachRunning { terminal: None };
    assert_eq!(said, [FromHost::Request(request)]);
}

#[test]
fn a_client_learns_why_it_cannot_attach() {
    let attach = |reason| {
        let message = "no".to_owned();
        let answers = vec![FromGuest::Refused(Refusal { reason, message })];
        run_client(answers, |agent| agent.attach_running(None))
            .0
            .unwrap_err()
    };
    let error = attach(Reason::InvalidRequest);
    assert!(matches!(error, AgentError::TooOld { .. }), "{error}");
    for reason in [Reason::NoProgram, Reason::Busy] {
        let error = attach(reason);
        let is_reason = matches!(&error, AgentError::Refused(refusal) if refusal.reason == reason);
        assert!(is_reason, "{error}");
    }
    let output = vec![FromGuest::Output(b"text".to_vec())];
    let error = run_client(output, |agent| agent.attach_running(None))
        .0
        .unwrap_err();
    assert!(matches!(error, AgentError::UnexpectedMessage), "{error}");
}

#[test]
fn a_guest_cannot_extend_the_time_limit_of_an_attachment() {
    let limit = Duration::from_millis(200);
    let socket = env::temp_dir().join(format!("kiln-sdk-slow-agent-{}", process::id()));
    let listener = UnixListener::bind(&socket).unwrap();
    let guest = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream.write_all(b"connected\n").unwrap();
        let mut answer = Vec::new();
        FromGuest::Output(vec![b' '; 40])
            .write(&mut answer)
            .unwrap();
        // The answer arrives byte by byte, until the client leaves.
        for byte in answer {
            if stream.write_all(&[byte]).is_err() {
                break;
            }
            thread::sleep(limit / 8);
        }
    });
    let agent = GuestAgent::new(&socket).with_timeout(limit);
    let error = agent.attach_running(None).unwrap_err();
    let is_timeout = matches!(error, AgentError::NotReached(VsockError::TimedOut));
    assert!(is_timeout, "{error}");
    fs::remove_file(socket).unwrap();
    guest.join().unwrap();
}

#[test]
fn copy_in_sends_the_files() {
    let directory = TestDirectory::new("in");
    fs::write(directory.join("file"), "text").unwrap();
    let from = directory.join("file");
    let ended = vec![FromGuest::Ended(Ending::Exited(0))];
    let (result, said) = run_client(ended, |agent| agent.copy_in(&from, "/srv"));
    result.unwrap();
    let request = FromHost::Request(Request::WriteFiles {
        path: "/srv".to_owned(),
        name: "file".to_owned(),
    });
    assert_eq!(said[0], request);
    assert_eq!(said[2], FromHost::Input(b"text".to_vec()));
    assert_eq!(said[3], FromHost::Input(Vec::new()));
}

#[test]
fn write_file_sends_the_content_in_parts() {
    let content = vec![b'x'; MAX_CONTENT_SIZE + 1];
    let ended = vec![FromGuest::Ended(Ending::Exited(0))];
    let write = |agent: &GuestAgent| agent.write_file("/srv/job", &content, 0o700);
    let (result, said) = run_client(ended, write);
    result.unwrap();
    let expected = [
        FromHost::Request(Request::WriteFiles {
            path: "/srv/job".to_owned(),
            name: String::new(),
        }),
        FromHost::Entry(Entry {
            path: Vec::new(),
            kind: EntryKind::File,
            mode: 0o700,
        }),
        FromHost::Input(content[1..].to_vec()),
        FromHost::Input(b"x".to_vec()),
        FromHost::Input(Vec::new()),
    ];
    assert_eq!(said, expected);
}

#[test]
fn a_command_receives_a_large_input_in_parts() {
    let input = vec![b'x'; MAX_CONTENT_SIZE + 1];
    let (result, said) = run_client(Vec::new(), |agent| {
        let command = agent.start(&Command::default())?;
        command.write_input(&[])?;
        command.write_input(&input)?;
        command.end_input()
    });
    result.unwrap();
    let expected = [
        FromHost::Input(input[1..].to_vec()),
        FromHost::Input(b"x".to_vec()),
        FromHost::Input(Vec::new()),
    ];
    assert_eq!(said[1..], expected);
}

#[test]
fn copy_out_writes_only_to_the_destination() {
    let directory = TestDirectory::new("out");
    let to = directory.join("to");
    fs::create_dir(&to).unwrap();
    let copy = |answers| run_client(answers, |agent| agent.copy_out("/srv/site", &to)).0;
    copy(vec![
        entry(&[], EntryKind::Directory),
        entry(&["page"], EntryKind::File),
        FromGuest::Output(b"text".to_vec()),
        FromGuest::Ended(Ending::Exited(0)),
    ])
    .unwrap();
    assert_eq!(fs::read(to.join("site/page")).unwrap(), b"text");

    let error = copy(vec![FromGuest::Ended(Ending::Exited(0))]).unwrap_err();
    assert!(matches!(error, AgentError::NotCopied(_)), "{error}");

    let answers = vec![
        entry(&[], EntryKind::File),
        FromGuest::Output(b"text".to_vec()),
        FromGuest::Ended(Ending::Exited(0)),
    ];
    let limited = |agent: &GuestAgent| {
        let agent = agent.clone().with_max_copy_size(ByteSize::from_bytes(3));
        agent.copy_out("/srv/large", &to)
    };
    let error = run_client(answers, limited).0.unwrap_err();
    assert!(matches!(error, AgentError::CopyTooLarge { .. }), "{error}");

    for path in [&["..", "bad"][..], &["/bad"], &["a/../../bad"]] {
        let error = copy(vec![entry(path, EntryKind::File)]).unwrap_err();
        assert!(matches!(error, AgentError::NotCopied(_)), "{error}");
    }
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
}

#[test]
fn several_threads_can_send_messages() {
    const COUNT: usize = 40;
    let (connection, guest) = UnixStream::pair().unwrap();
    let command = RunningCommand::new(connection);
    let (command, input) = (&command, &*vec![b'x'; MAX_CONTENT_SIZE]);
    // An error in this closure drops `guest`, which ends the other threads.
    let (inputs, controls) = thread::scope(move |scope| {
        let write = move || (0..COUNT).for_each(|_| command.write_input(input).unwrap());
        scope.spawn(write);
        scope.spawn(write);
        scope.spawn(move || {
            for _ in 0..COUNT {
                command.control(Control::Signal(15)).unwrap();
            }
        });
        let mut counts = (0, 0);
        for _ in 0..3 * COUNT {
            match FromHost::read(&mut &guest).unwrap().unwrap() {
                FromHost::Input(content) => {
                    assert_eq!(content, input);
                    counts.0 += 1;
                }
                FromHost::Control(Control::Signal(15)) => counts.1 += 1,
                message => panic!("{message:?}"),
            }
        }
        counts
    });
    assert_eq!((inputs, controls), (2 * COUNT, COUNT));
}
