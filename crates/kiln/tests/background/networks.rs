//! Tests of network policies and published ports of managed networks.

use std::fs;
use std::io::Read;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::process::Command;
use std::time::Duration;

use kiln_lab_files::{LimitedReader, wait_until};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::{Value, json};

use crate::user::{COUNT, User};

#[test]
#[ignore = "needs a lab host"]
fn the_egress_policy_can_change() {
    let user = User::new();
    let flags = ["run", "--detach", "--net=reach=dns+tcp:10.0.0.5:5432"];
    let forkable = ["--set=lifecycle.forkable=true"];
    user.run_script_with(&flags, "web", COUNT, &forkable);
    let reach = |vm: &str| user.inspect(vm)["spec"]["networks"][0]["reach"].clone();
    assert_eq!(reach("web"), json!(["dns", "tcp:10.0.0.5:5432"]));
    user.kiln(&["update", "web", "--net=reach=internet"]);
    assert_eq!(reach("web"), json!(["internet"]));
    // A child has the same network policy.
    user.kiln(&["fork", "web", "--count=1"]);
    assert_eq!(reach("web-1"), json!(["internet"]));
    user.kiln(&["update", "web-1", "--net=reach=[]"]);
    assert_eq!(
        (reach("web-1"), reach("web")),
        (json!([]), json!(["internet"]))
    );
    // A guest that has lost its network does not regain it.
    for (vm, expected) in [("web", json!(["internet"])), ("web-1", json!([]))] {
        user.kiln(&["stop", "--force", vm]);
        user.kiln(&["start", vm]);
        assert_eq!(reach(vm), expected);
    }
    // The changes before a wrong one remain, also after a restart.
    let wrong = [
        "update",
        "web",
        "--net=reach=[]",
        "--net=id=net1,reach=internet",
    ];
    user.expect_failure(&wrong, 2, "KILN-E0205");
    assert_eq!(reach("web"), json!([]));
    user.kiln(&["stop", "--force", "web"]);
    user.kiln(&["start", "web"]);
    assert_eq!(reach("web"), json!([]));
}

#[test]
#[ignore = "needs a lab host"]
fn the_metadata_can_change() {
    let user = User::new();
    let set = ["--set=metadata.name=web", "--set=lifecycle.forkable=true"];
    user.run_script_with(&["run", "--detach", "--net"], "web", COUNT, &set);
    let metadata = |vm: &str| user.inspect(vm)["spec"]["metadata"].clone();
    assert_eq!(metadata("web"), json!({ "name": "web" }));
    // The new metadata replaces the previous metadata completely.
    user.kiln(&["update", "web", "--set=metadata.key=7"]);
    assert_eq!(metadata("web"), json!({ "key": 7 }));
    user.kiln(&["fork", "web", "--count=1"]);
    assert_eq!(metadata("web-1"), json!({ "key": 7 }));
    user.kiln(&["update", "web-1", "--set=metadata={}"]);
    assert_eq!(
        (metadata("web-1"), metadata("web")),
        (json!({}), json!({ "key": 7 }))
    );

    user.run_script_with(&["run", "--detach", "--net"], "other", COUNT, &[]);
    assert_eq!(metadata("other"), Value::Null);
    let update = ["update", "other", "--set=metadata.name=x"];
    user.expect_failure(&update, 2, "KILN-E0205");
}

/// Returns a port of the loopback address that no program uses.
fn free_port() -> u16 {
    let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    free.local_addr().unwrap().port()
}

/// Waits until a guest greets TCP clients on port 7000, and returns its greeting.
pub(crate) fn greeting(address: &str) -> String {
    let mut text = String::new();
    wait_until("a greeting", || {
        text.clear();
        let stream = TcpStream::connect((address, 7000));
        stream.is_ok_and(|stream| LimitedReader::new(stream).read_to_string(&mut text).is_ok())
    });
    text
}

/// Returns whether a guest answers on a port of the loopback address of the host.
fn answers(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)) else {
        return false;
    };
    let timeout = Some(Duration::from_millis(500));
    stream.set_read_timeout(timeout).unwrap();
    let mut text = String::new();
    stream.read_to_string(&mut text).is_ok() && text == "FROM-GUEST\n"
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_can_use_a_running_passt() {
    let user = User::new();
    let port = free_port();
    let socket = user.directory.join("passt.sock");
    let id = user.directory.join("passt.pid");
    let options = format!(
        "--quiet --ipv4-only --no-map-gw --address 198.18.0.2 --netmask 30 --gateway 198.18.0.1 \
         --mtu 65520 --dns-forward 198.18.0.1 --tcp-ports 127.0.0.1/{port}:7000"
    );
    let start_passt = || {
        let mut passt = Command::new("passt");
        let passt = passt.args(options.split(' '));
        let passt = passt.arg("--socket").arg(&socket).arg("--pid").arg(&id);
        assert!(passt.status().unwrap().success());
        Killed(fs::read_to_string(&id).unwrap().trim().parse().unwrap())
    };
    let passt = start_passt();

    let network = format!("--net=socket={}", socket.display());
    let script = "while true; do busybox nc -l -p 7000 -e echo FROM-GUEST; done";
    let forkable = ["--set=lifecycle.forkable=true"];
    user.run_script_with(&["run", "--detach", &network], "web", script, &forkable);
    wait_until("the guest answers", || answers(port));

    // passt has a single client, so a child gets a new passt process.
    user.kiln(&["fork", "web"]);
    let card = |vm: &str| user.inspect(vm)["spec"]["networks"][0].clone();
    assert_eq!(card("web")["socket"], json!(socket));
    assert_eq!(card("web-1")["backend"], "user");
    assert_eq!(card("web-1")["socket"], Value::Null);
    // `nc` does not listen for a moment after each connection.
    wait_until("the parent still answers", || answers(port));

    // A VM connects to the socket again when it starts. The test replaces passt, because versions
    // before 2025_09_11 crash if a connection to the published port arrives without a client.
    user.kiln(&["stop", "--force", "web"]);
    drop(passt);
    wait_until("the port is free", || {
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
    });
    let _passt = start_passt();
    user.kiln(&["start", "web"]);
    wait_until("the guest answers again", || answers(port));
}

/// A process that is killed on drop.
struct Killed(i32);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = kill(Pid::from_raw(self.0), Signal::SIGKILL);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn an_unprivileged_user_can_publish_a_port() {
    let user = User::unprivileged();
    let version: Value = serde_json::from_str(&user.kiln(&["version", "--output=json"])).unwrap();
    let has = |name: &str| {
        let mut features = version["features"].as_array().unwrap().iter();
        features.any(|feature| feature == name)
    };
    assert!(
        has("network.user") && !has("network.automatic"),
        "{version}"
    );

    let port = free_port();
    let network = format!("--net=ports={port}:7000");
    let script = "echo READY; while true; do busybox nc -l -p 7000 -e echo FROM-GUEST; done";
    let forkable = ["--set=lifecycle.forkable=true"];
    user.run_script_with(&["run", "--detach", &network], "web", script, &forkable);
    // passt accepts connections while the guest is still booting, and these connections hang.
    user.wait_for_output("web", "\nREADY");
    wait_until("the guest answers", || answers(port));

    // The published port remains with the parent, and a child has no published port.
    user.kiln(&["fork", "web"]);
    let card = |vm: &str| user.inspect(vm)["spec"]["networks"][0].clone();
    assert_eq!(card("web")["ports"], json!([format!("{port}:7000")]));
    assert_eq!(card("web-1")["backend"], "user");
    assert_eq!(card("web-1")["ports"], Value::Null);
    // `nc` does not listen for a moment after each connection.
    wait_until("the parent still answers", || answers(port));

    // A child can publish other ports, also after a restart.
    let of_child = free_port();
    let network = format!("--net=net0=ports={of_child}:7000");
    user.kiln(&["fork", "web", &network]);
    let ports = json!([format!("{of_child}:7000")]);
    assert_eq!(card("web-2")["ports"], ports);
    wait_until("the child answers", || answers(of_child));
    user.kiln(&["rm", "--force", "web-2"]);
    let taken = format!("--net=net0=ports={port}:7000");
    user.expect_failure(&["fork", "web", &taken], 1, "KILN-E0415");
    // `nc` does not listen for a moment after each connection.
    wait_until("the parent still answers", || answers(port));

    // The network remains during a restart of the guest, and is removed with the VM.
    user.kiln(&["stop", "--force", "web"]);
    user.kiln(&["start", "web"]);
    wait_until("the guest answers again", || answers(port));
    user.kiln(&["rm", "--force", "web"]);
    wait_until("the port is free", || {
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
    });
}
