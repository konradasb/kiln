//! Tests of snapshots into files of the client and into the response.

use kiln_unix_socket::MAX_PASSED_FILES;

use super::*;

#[test]
fn a_snapshot_response_follows_its_completion() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let paths = ["state", "memory"].map(|name| directory.0.join(name));
    let files = paths.each_ref().map(|path| fs::File::create(path).unwrap());
    let files = files.each_ref().map(AsFd::as_fd);

    let mut client = ask_for_snapshot(&directory.socket(), [0, 1], &files);
    // Requests during the snapshot are answered afterwards, even if the client has shut down its
    // sending side.
    let last = LIST.replace("\r\n\r\n", "\r\nConnection: close\r\n\r\n");
    client.write_all(last.as_bytes()).unwrap();
    client.shutdown(Shutdown::Write).unwrap();
    client.set_nonblocking(true).unwrap();
    server.serve(service);
    server.serve(service);
    assert_eq!(service.saving, SavingState::Writing);
    assert!(server.has_output(), "the response is outstanding");
    let mut bytes = [0; 4096];
    let error = client.read(&mut bytes).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::WouldBlock);
    // The pending request does not wake the caller.
    let mut polled: Vec<_> = server.files().collect();
    let now = rustix::event::Timespec::default();
    assert_eq!(poll(&mut polled, Some(&now)), Ok(0));
    drop(polled);

    service.saving = SavingState::Done;
    server.serve(service);
    let answers = receive(&mut server, &mut client, usize::MAX);
    let (first, second) = answers.split_once("HTTP/1.1 200 ").unwrap();
    assert!(first.starts_with("HTTP/1.1 201 "), "{answers}");
    assert!(first.contains("\"memory_size\":\"512MiB\""), "{answers}");
    assert!(second.contains("\"vms\""), "{answers}");
    let written = paths.map(|path| fs::read_to_string(path).unwrap());
    assert_eq!(written, ["state", "memory"]);
}

#[test]
fn a_disconnect_cancels_the_snapshot() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let file = fs::File::create(directory.0.join("file")).unwrap();
    let files = [file.as_fd(), file.as_fd()];
    let client = ask_for_snapshot(&directory.socket(), [0, 1], &files);
    server.serve(service);
    assert_eq!(service.saving, SavingState::Writing);
    drop(client);
    let mut polled: Vec<_> = server.files().collect();
    let now = rustix::event::Timespec::default();
    assert_eq!(poll(&mut polled, Some(&now)), Ok(1), "the server wakes up");
    drop(polled);
    server.serve(service);
    assert_eq!(service.saving, SavingState::Idle);
    assert_eq!(server.files().count(), 1);
}

#[test]
fn a_snapshot_can_follow_a_cancelled_one_at_once() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let file = fs::File::create(directory.0.join("file")).unwrap();
    let files = [file.as_fd(), file.as_fd()];
    // The server finds the end of the first connection together with the requests on the second
    // and the third one.
    let mut waiting = UnixStream::connect(directory.socket()).unwrap();
    server.serve(service);
    let first = ask_for_snapshot(&directory.socket(), [0, 1], &files);
    server.serve(service);
    assert_eq!(service.saving, SavingState::Writing);
    drop(first);
    waiting.write_all(LIST.as_bytes()).unwrap();
    let mut second = ask_for_snapshot(&directory.socket(), [0, 1], &files);
    server.serve(service);
    assert_eq!(service.saving, SavingState::Writing);
    service.saving = SavingState::Done;
    server.serve(service);
    let answer = receive(&mut server, &mut second, 1);
    assert!(answer.starts_with("HTTP/1.1 201 "), "{answer}");
}

#[test]
fn requests_after_a_snapshot_stream_are_not_executed() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    let body = r#"{"stream":{}}"#;
    let length = body.len();
    let head = format!("POST /v1/vms/web/snapshots HTTP/1.1\r\nContent-Length: {length}");
    write!(
        client,
        "{head}\r\n\r\n{body}DELETE /v1/vms/web HTTP/1.1\r\n\r\n"
    )
    .unwrap();
    server.serve(service);
    // The client leaves when the stream ends, and another request reveals it.
    service.saving = SavingState::Done;
    drop(client);
    let mut other = UnixStream::connect(directory.socket()).unwrap();
    other.write_all(LIST.as_bytes()).unwrap();
    for _ in 0..3 {
        server.serve(service);
    }
    assert!(service.vm.is_some());
}

#[test]
fn a_snapshot_can_be_the_response() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut service_with_vm();
    let body = r#"{"stream":{"disks":["a"]}}"#;
    let ask = || {
        let mut client = UnixStream::connect(directory.socket()).unwrap();
        let length = body.len();
        let head = format!("POST /v1/vms/web/snapshots HTTP/1.1\r\nContent-Length: {length}");
        write!(client, "{head}\r\n\r\n{body}").unwrap();
        client
    };
    for (outcome, is_kept) in [(SavingState::Writing, true), (SavingState::Done, false)] {
        let mut client = ask();
        server.serve(service);
        service.saving = outcome;
        server.serve(service);
        assert_eq!(server.files().count(), if is_kept { 2 } else { 1 });
        if is_kept {
            // The client may disconnect before the end.
            drop(client);
            server.serve(service);
            assert_eq!(service.saving, SavingState::Idle);
            continue;
        }
        // The end of the snapshot closes the connection.
        let mut answer = String::new();
        client.read_to_string(&mut answer).unwrap();
        let (head, stream) = answer.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200 "), "{answer}");
        assert!(
            head.contains("application/vnd.kiln.snapshot-stream"),
            "{answer}"
        );
        assert_eq!(stream, "stream of {\"a\"}");
    }
}

#[test]
fn missing_and_unexpected_files_are_errors() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let file = fs::File::create(directory.0.join("file")).unwrap();
    let file = file.as_fd();
    for (positions, count, pointer) in [
        ([0, 1], 0, "/state/fd"),
        ([0, 1], 1, "/memory/fd"),
        ([1, 1], 2, "/memory/fd"),
        ([0, usize::MAX], 2, "/memory/fd"),
    ] {
        let files = [file; 2];
        let mut client = ask_for_snapshot(&directory.socket(), positions, &files[..count]);
        let answer = receive(&mut server, &mut client, 1);
        assert!(answer.starts_with("HTTP/1.1 422 "), "{answer}");
        assert!(answer.contains(pointer), "{answer}");
    }
    // An operation without files refuses them.
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    send_with_files(&client, LIST.as_bytes(), &[file]).unwrap();
    let answer = receive(&mut server, &mut client, 1);
    assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
}

#[test]
fn the_number_of_files_of_a_request_is_limited() {
    let directory = Directory::new();
    let mut server = Server::bind(&directory.socket(), version()).unwrap();
    let service = &mut SimulatedService::default();
    let mut client = UnixStream::connect(directory.socket()).unwrap();
    // Each byte of the request arrives with a file.
    let mut send_file = |client: &UnixStream| {
        send_with_files(client, b"G", &[client.as_fd()]).unwrap();
        server.serve(service);
    };
    for _ in 0..MAX_PASSED_FILES {
        send_file(&client);
    }
    client.set_nonblocking(true).unwrap();
    let error = client.read(&mut [0]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::WouldBlock);
    send_file(&client);
    let mut answer = String::new();
    client.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
    // The server has closed the files, which are duplicates of the client's end.
    drop(client);
    server.serve(service);
    assert_eq!(server.files().count(), 1);
}
