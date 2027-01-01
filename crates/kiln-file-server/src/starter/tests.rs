use std::fs::File;
use std::io::pipe;

use super::simulation::SimulatedStarter;
use super::*;

/// Returns a starter that divides this number of open files, with the socket of the first VM.
fn starter(limit: usize) -> (SimulatedStarter, UnixStream) {
    SimulatedStarter::new(limit).unwrap()
}

/// Requests a server. The starter may have closed the connection.
fn request(client: &UnixStream) {
    let file = File::open("/").unwrap();
    let message = Message::Server(Access::ReadOnly, ExtendedAttributes::Unsupported);
    let _ = send_with_files(client, &message.to_bytes(), &[file.as_fd(), file.as_fd()]);
}

/// Connects another VM through an existing connection, and handles the message.
fn connect(starter: &mut SimulatedStarter, client: &UnixStream) -> UnixStream {
    let (new, socket) = UnixStream::pair().unwrap();
    let message = Message::Connection.to_bytes();
    let _ = send_with_files(client, &message, &[socket.as_fd()]);
    // macOS can disconnect the socket if this process closes it first.
    starter.serve().unwrap();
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
    let (mut starter, client) = starter(100);
    // The VM has received its message itself, after the starter has noticed the message.
    starter.starter.receive_from(0);
    assert_eq!(starter.connection_count(), 1);
    request(&client);
    starter.serve().unwrap();
    assert_eq!(starter.server_count(), 1);
}

#[test]
fn the_starter_ends_with_the_vms() {
    let (mut starter, client) = starter(100);
    let (reader, writer) = pipe().unwrap();
    starter.starter.end_of_vms = Some(Rc::new(reader.into()));
    // The connections stay open, like those whose far ends are in the starter itself.
    let _child = connect(&mut starter, &client);
    starter.serve().unwrap();
    assert_eq!(starter.connection_count(), 2);
    drop(writer);
    starter.starter.serve_once().unwrap();
    assert_eq!(starter.connection_count(), 0);
}

#[test]
fn a_vm_cannot_use_up_the_servers_of_others() {
    let (mut starter, client) = starter(100);
    let greedy = connect(&mut starter, &client);
    let sibling = connect(&mut starter, &client);
    starter.serve().unwrap();
    for _ in 0..100 {
        request(&greedy);
        starter.serve().unwrap();
    }
    // 50 files are for the VMs. Two connections belong to others, and 24 files remain for them.
    assert_eq!(starter.server_count(), 23);
    for other in [&client, &sibling] {
        request(other);
        starter.serve().unwrap();
    }
    assert_eq!(starter.server_count(), 25);
    // Neither it nor a new connection of it can have another one.
    request(&greedy);
    request(&connect(&mut starter, &greedy));
    starter.serve().unwrap();
    assert_eq!(starter.server_count(), 25);
    // The exit of its servers gives the VM new ones.
    (0..5).for_each(|_| starter.end_server());
    starter.serve().unwrap();
    assert_eq!(starter.server_count(), 20);
    request(&greedy);
    starter.serve().unwrap();
    assert_eq!(starter.server_count(), 21);
}

#[test]
fn a_vm_cannot_use_up_the_connections_of_others() {
    let (mut starter, client) = starter(100);
    // Each new connection introduces the next one, so that no client introduces many.
    let mut descendants = vec![connect(&mut starter, &client)];
    for _ in 0..100 {
        starter.serve().unwrap();
        let next = connect(&mut starter, descendants.last().unwrap());
        descendants.push(next);
    }
    // 25 files are for connections, and one of them is that of the first VM.
    assert_eq!(starter.connection_count(), 13);
    let _child = connect(&mut starter, &client);
    starter.serve().unwrap();
    assert_eq!(starter.connection_count(), 14);
    // Files remain for servers when no further VM can connect.
    let _children: Vec<_> = (0..20).map(|_| connect(&mut starter, &client)).collect();
    starter.serve().unwrap();
    assert_eq!(starter.connection_count(), 25);
    request(&descendants[0]);
    starter.serve().unwrap();
    assert_eq!(starter.server_count(), 1);
}
