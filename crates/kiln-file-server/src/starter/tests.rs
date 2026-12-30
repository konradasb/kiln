use std::cell::RefCell;
use std::fs::File;
use std::rc::Rc;

use super::*;

/// The far ends of the descriptors of all processes. Dropping one simulates the exit of a server.
type Processes = Rc<RefCell<Vec<UnixStream>>>;

/// A simulation of [`start_server`].
type Start = Box<dyn Fn(&Request) -> io::Result<Option<OwnedFd>>>;

/// Returns a starter that divides this number of open files and simulates its servers, with the
/// socket of the first VM and the servers.
fn starter(limit: usize) -> (Starter<Start>, UnixStream, Processes) {
    let (client, socket) = UnixStream::pair().unwrap();
    let processes = Processes::default();
    let running = Rc::clone(&processes);
    let start: Start = Box::new(move |_| {
        let (near, far) = UnixStream::pair()?;
        running.borrow_mut().push(far);
        Ok(Some(near.into()))
    });
    let starter = Starter::new(socket, SharedOpenFiles::new(limit), start);
    (starter, client, processes)
}

/// Handles all messages and exits.
fn serve_all(starter: &mut Starter<Start>) {
    let now = Timespec::default();
    while starter.wait(Some(&now)).unwrap().contains(&true) {
        starter.serve_once().unwrap();
    }
}

/// Requests a server. The starter may have closed the connection.
fn request(client: &UnixStream) {
    let file = File::open("/dev/null").unwrap();
    let message = Message::Server(Access::ReadOnly, ExtendedAttributes::Unsupported);
    let _ = send_with_files(client, &message.to_bytes(), &[file.as_fd(), file.as_fd()]);
}

/// Connects another VM through an existing connection, and handles the message.
fn connect(starter: &mut Starter<Start>, client: &UnixStream) -> UnixStream {
    let (new, socket) = UnixStream::pair().unwrap();
    let message = Message::Connection.to_bytes();
    let _ = send_with_files(client, &message, &[socket.as_fd()]);
    // macOS can disconnect the socket if this process closes it first.
    serve_all(starter);
    new
}

#[test]
fn late_confirmations_do_not_count_for_the_next_message() {
    let (near, far) = UnixStream::pair().unwrap();
    let starter = ServerStarter {
        socket: near,
        barrier: Barrier::of_this_process().unwrap(),
    };
    // More than one read returns.
    send(&far, &[0; 20], SendFlags::empty()).unwrap();
    starter.discard_confirmations();
    let result = recv(&starter.socket, &mut [0; 1], RecvFlags::DONTWAIT);
    assert_eq!(result.unwrap_err(), rustix::io::Errno::AGAIN);
}

#[test]
fn messages_survive_their_conversion() {
    for access in [Access::ReadOnly, Access::ReadWrite] {
        for attributes in [
            ExtendedAttributes::Unsupported,
            ExtendedAttributes::Supported,
        ] {
            let message = Message::Server(access, attributes);
            assert_eq!(Message::from_bytes(message.to_bytes()), Some(message));
        }
    }
    let connection = Message::Connection;
    assert_eq!(Message::from_bytes(connection.to_bytes()), Some(connection));
    assert_eq!(Message::from_bytes([2; MESSAGE_SIZE]), None);
}

#[test]
fn the_starter_does_not_wait_for_a_message_that_has_disappeared() {
    let (mut starter, client, _processes) = starter(100);
    // The VM has received its message itself, after the starter has noticed the message.
    starter.receive_from(0);
    assert_eq!(starter.clients.len(), 1);
    request(&client);
    serve_all(&mut starter);
    assert_eq!(starter.servers.len(), 1);
}

#[test]
fn a_vm_cannot_use_up_the_servers_of_others() {
    let (mut starter, client, processes) = starter(100);
    let greedy = connect(&mut starter, &client);
    let sibling = connect(&mut starter, &client);
    serve_all(&mut starter);
    for _ in 0..100 {
        request(&greedy);
        serve_all(&mut starter);
    }
    // 50 files are for the VMs. Two connections belong to others, and 24 files remain for them.
    assert_eq!(starter.servers.len(), 23);
    for other in [&client, &sibling] {
        request(other);
        serve_all(&mut starter);
    }
    assert_eq!(starter.servers.len(), 25);
    // Neither it nor a new connection of it can have another one.
    request(&greedy);
    request(&connect(&mut starter, &greedy));
    serve_all(&mut starter);
    assert_eq!(starter.servers.len(), 25);
    // The exit of its servers gives the VM new ones.
    processes.borrow_mut().drain(..5);
    serve_all(&mut starter);
    assert_eq!(starter.servers.len(), 20);
    request(&greedy);
    serve_all(&mut starter);
    assert_eq!(starter.servers.len(), 21);
}

#[test]
fn a_vm_cannot_use_up_the_connections_of_others() {
    let (mut starter, client, _processes) = starter(100);
    // Each new connection introduces the next one, so that no client introduces many.
    let mut descendants = vec![connect(&mut starter, &client)];
    for _ in 0..100 {
        serve_all(&mut starter);
        let next = connect(&mut starter, descendants.last().unwrap());
        descendants.push(next);
    }
    // 25 files are for connections, and one of them is that of the first VM.
    assert_eq!(starter.clients.len(), 13);
    let _child = connect(&mut starter, &client);
    serve_all(&mut starter);
    assert_eq!(starter.clients.len(), 14);
    // Files remain for servers when no further VM can connect.
    let _children: Vec<_> = (0..20).map(|_| connect(&mut starter, &client)).collect();
    serve_all(&mut starter);
    assert_eq!(starter.clients.len(), 25);
    request(&descendants[0]);
    serve_all(&mut starter);
    assert_eq!(starter.servers.len(), 1);
}
