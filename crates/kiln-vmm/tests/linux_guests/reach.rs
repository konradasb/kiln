//! The egress allowlist of a guest. The guest runs the commands of the host, to which it can always
//! respond.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use kiln_spec::VsockSpec;
use kiln_vmm::{Action, PausedMachine, Vm};

use crate::automatic_network::{Outside, PORT, guest_address, spec, wait_for_answer};
use crate::restore::moved;
use crate::scratch_file::ScratchFile;
use crate::vsock;

/// A command with which a guest runs the commands from a connection.
pub(crate) const OBEY: &str = "while true; do busybox nc -l -p 7000 -e /bin/sh; done";

/// Starts this command repeatedly until the first connection.
pub(crate) const ANSWER_ONCE: &str = "busybox nc -l -p 7000 -e echo FROM-GUEST";

/// Requests the address of the guest from the outside peer, and prints it.
const ASK_OUTSIDE: &str = "busybox nc -w 1 10.88.0.2 5000 </dev/null || echo NOT-REACHED";

/// Resolves a name with the name server.
const ASK_NAME: &str = "busybox timeout 1 busybox nslookup kiln.test 198.18.0.1 || echo NO-NAME";

/// Connects to the public address of the outside peer.
const ASK_PUBLIC: &str = "busybox nc -w 1 11.22.33.44 5000 </dev/null || echo NOT-REACHED";

/// Resolves the name of the public address.
pub(crate) const ASK_PUBLIC_NAME: &str = "busybox nslookup -type=a public.test 198.18.0.1";

/// Returns a machine whose guest can reach only these destinations.
fn start(reach: &[&str]) -> Vm {
    let mut spec = spec();
    let reach = reach.iter().map(|to| to.parse().unwrap());
    spec.networks[0].reach = Some(reach.collect());
    spec.boot.extra_arguments = Some(format!("init=/bin/sh -- -c \"{ANSWER_ONCE}; {OBEY}\""));
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    vm
}

/// Runs a command in a guest. Returns its output.
pub(crate) fn ask(guest: SocketAddr, command: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(output) = try_to_ask(guest, command) {
            return output;
        }
        // There is no listener between two commands.
        assert!(Instant::now() < deadline, "no answer to {command}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Runs a command in a guest, if it listens.
fn try_to_ask(guest: SocketAddr, command: &str) -> Option<String> {
    let mut stream = TcpStream::connect_timeout(&guest, Duration::from_secs(1)).ok()?;
    let timeout = Some(Duration::from_secs(10));
    stream.set_read_timeout(timeout).ok()?;
    writeln!(stream, "{command} 2>&1; echo END; exit").ok()?;
    let mut output = String::new();
    stream.read_to_string(&mut output).ok()?;
    output.contains("END").then_some(output)
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_reaches_only_its_allowlist() {
    let _outside = Outside::of_new_host();
    let mut vm = start(&["dns", "tcp:10.88.0.2:5001"]);
    let guest = guest_address();
    assert_eq!(guest.port(), PORT);
    wait_for_answer(guest);
    let output = ask(guest, &format!("{ASK_OUTSIDE}; {ASK_NAME}"));
    assert!(output.contains("NOT-REACHED"), "{output}");
    assert!(output.contains("10.9.8.7"), "{output}");
    let refused = vm.activity().networks[0].1.sent.refused;
    assert!(refused > 0);

    // The allowlist can change at any time, and also applies to open connections.
    let mut allow = |reach: &[&str]| {
        let reach = reach.iter().map(|to| to.parse().unwrap()).collect();
        vm.allow_only("net0", reach).unwrap();
    };
    allow(&["tcp:10.88.0.0/24:5000"]);
    let output = ask(guest, &format!("{ASK_OUTSIDE}; {ASK_NAME}"));
    assert!(output.contains("SEEN-AS"), "{output}");
    assert!(output.contains("NO-NAME"), "{output}");
    // Private networks are not part of the internet, and this name server is in one.
    allow(&["internet"]);
    let output = ask(guest, &format!("{ASK_OUTSIDE}; {ASK_NAME}"));
    assert!(output.contains("NOT-REACHED"), "{output}");
    assert!(output.contains("10.9.8.7"), "{output}");
    allow(&[]);
    let output = ask(
        guest,
        &format!("{ASK_OUTSIDE}; {ASK_NAME}; busybox ping -c 1 -W 1 10.88.0.2"),
    );
    assert!(output.contains("NOT-REACHED"), "{output}");
    assert!(output.contains("NO-NAME"), "{output}");
    assert!(output.contains("100% packet loss"), "{output}");
    allow(&["everything"]);
    assert!(ask(guest, ASK_OUTSIDE).contains("SEEN-AS"));

    assert_eq!(vm.spec().networks[0].reach.as_ref().unwrap().len(), 1);
    assert!(vm.allow_only("net1", Vec::new()).is_err());
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_reaches_only_the_names_in_its_allowlist() {
    let _outside = Outside::of_new_host();
    let _vm = start(&["public.test:5000", "private.test"]);
    let guest = guest_address();
    wait_for_answer(guest);
    let output = ask(guest, ASK_PUBLIC);
    assert!(output.contains("NOT-REACHED"), "{output}");
    // The filter answers the question for another name, so the guest does not wait.
    let output = ask(guest, &format!("{ASK_NAME}; {ASK_PUBLIC}"));
    assert!(output.contains("NXDOMAIN"), "{output}");
    assert!(output.contains("NOT-REACHED"), "{output}");
    let output = ask(guest, &format!("{ASK_PUBLIC_NAME}; {ASK_PUBLIC}"));
    assert!(output.contains("11.22.33.44"), "{output}");
    assert!(output.contains("SEEN-AS"), "{output}");
    // The name server decides which address a name has, but it cannot permit a private one.
    let output = ask(
        guest,
        "busybox nslookup -type=a private.test 198.18.0.1; busybox ping -c 1 -W 1 10.9.8.7",
    );
    assert!(output.contains("10.9.8.7"), "{output}");
    assert!(output.contains("100% packet loss"), "{output}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_restored_guest_reaches_the_names_that_it_has_looked_up() {
    let _outside = Outside::of_new_host();
    let socket = ScratchFile::new("reach-vsock");
    let mut spec = spec();
    spec.networks[0].reach = Some(vec!["public.test".parse().unwrap()]);
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.path().to_owned()),
        ..VsockSpec::default()
    });
    spec.name_devices();
    let running = PausedMachine::new(spec, None).unwrap().resume().unwrap();
    let output = vsock::ask(socket.path(), ASK_PUBLIC_NAME);
    assert!(output.contains("11.22.33.44"), "{output}");
    let running = moved(running.pause().unwrap()).resume().unwrap();
    let output = vsock::ask(socket.path(), ASK_PUBLIC);
    assert!(output.contains("SEEN-AS"), "{output}");
    drop(running);
}
