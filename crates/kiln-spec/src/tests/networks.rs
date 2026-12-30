//! Tests of the network devices in a spec.

use std::path::Path;

use super::*;

#[test]
fn only_tap_devices_that_kiln_opens_have_several_queues() {
    for card in [
        "tap = 'a', queues = 0",
        "tap = 'a', queues = 65",
        "tap = '/dev/fd/5', queues = 2",
        "backend = 'user', queues = 2",
    ] {
        let error = check(&format!("boot.kernel = 'a'\nnetworks = [{{ {card} }}]")).unwrap_err();
        assert_eq!(error.pointer(), "/networks/0/queues", "{card}: {error}");
    }
}

#[test]
fn vhost_excludes_functions_that_handle_each_frame() {
    let of_cards = |cards: &str, rest: &str| {
        check(&format!(
            "boot.kernel = 'a'\nnetworks = [{{ vhost = true, {cards} }}]\n{rest}"
        ))
    };
    of_cards("tap = 'a', queues = 2, reach = ['everything']", "").unwrap();
    of_cards("tap = '/dev/fd/5'", "memory.track_changes = true").unwrap();
    for (card, rest) in [
        ("backend = 'automatic'", ""),
        ("backend = 'user'", ""),
        ("tap = 'a', send_rate_limit = { operations = 5 }", ""),
        ("tap = 'a', receive_rate_limit = { operations = 5 }", ""),
        (
            "tap = 'a', rate_limit_group = 'b'",
            "rate_limits.b = { operations = 5 }",
        ),
        ("tap = 'a'", "metadata = { a = 1 }"),
        ("tap = 'a'", "memory.max = '4GiB'"),
    ] {
        let error = of_cards(card, rest).unwrap_err();
        assert_eq!(error.pointer(), "/networks/0/vhost", "{card}: {error}");
    }
}

#[test]
fn only_the_tap_backend_has_a_tap_device() {
    let spec = |networks: &str| check(&format!("boot.kernel = 'vmlinux'\nnetworks = [{networks}]"));
    let both = spec("{ tap = 'tap0' }, { backend = 'automatic' }").unwrap();
    assert_eq!(both.networks[0].backend, NetworkBackend::Tap);
    let address = " ip=198.18.0.2::198.18.0.1:255.255.255.252::eth1:off:198.18.0.1 \
                   net.ifnames=0";
    let arguments = both.kernel_arguments();
    assert!(arguments.ends_with(address), "{arguments}");
    let user = spec("{ backend = 'user' }").unwrap();
    assert!(user.kernel_arguments().contains("::eth0:off:"));
    let mut with_initramfs = user;
    with_initramfs.boot.initramfs = Some("initramfs".into());
    assert!(!with_initramfs.kernel_arguments().contains(" ip="));
    for wrong in [
        "{}",
        "{ backend = 'automatic', tap = 'tap0' }",
        "{ backend = 'user', tap = 'tap0' }",
    ] {
        let error = spec(wrong).unwrap_err();
        assert_eq!(error.pointer(), "/networks/0/tap", "{error}");
    }
}

#[test]
fn a_tap_device_cannot_have_a_network_policy() {
    let spec = |card: &str| {
        check(&format!(
            "boot.kernel = 'vmlinux'\nnetworks = [{{ {card} }}]"
        ))
    };
    let some = "backend = 'automatic', reach = ['internet', 'tcp:10.0.0.5:5432']";
    let some = spec(some).unwrap();
    let reach = some.networks[0].reach.as_ref().unwrap();
    assert_eq!(reach[1].to_string(), "tcp:10.0.0.5:5432");
    assert!(spec("backend = 'automatic', reach = []").is_ok());
    assert!(spec("tap = 'tap0', reach = ['everything']").is_ok());
    for (wrong, place) in [
        ("tap = 'tap0', reach = []", "/networks/0/reach"),
        ("tap = 'tap0', reach = ['internet']", "/networks/0/reach"),
        (
            "backend = 'automatic', reach = ['10.0.0.5/8']",
            "/networks/0/reach/0",
        ),
    ] {
        let error = spec(wrong).unwrap_err();
        assert_eq!(error.pointer(), place, "{error}");
    }
}

#[test]
fn only_a_userspace_network_supports_published_ports() {
    let spec = |card: &str| {
        check(&format!(
            "boot.kernel = 'vmlinux'\nnetworks = [{{ {card} }}]"
        ))
    };
    // Ports with equal numbers do not conflict if the protocol or the address differs.
    let ports = "['80:80', 'udp:80:80', '10.0.0.1:80:80']";
    assert!(spec(&format!("backend = 'user', reach = [], ports = {ports}")).is_ok());
    for (wrong, place) in [
        ("tap = 'tap0', ports = ['80:80']", "/networks/0/ports"),
        (
            "backend = 'automatic', ports = ['80:80']",
            "/networks/0/ports",
        ),
        (
            "backend = 'user', ports = ['80:80', '80']",
            "/networks/0/ports/1",
        ),
        (
            "backend = 'user', ports = ['80:80', '80:81']",
            "/networks/0/ports/1",
        ),
    ] {
        let error = spec(wrong).unwrap_err();
        assert_eq!(error.pointer(), place, "{error}");
    }
}

#[test]
fn only_a_userspace_network_has_a_socket() {
    let spec = |card: &str| {
        check(&format!(
            "boot.kernel = 'vmlinux'\nnetworks = [{{ {card} }}]"
        ))
    };
    let mut valid = spec("backend = 'user', socket = 'passt.sock', reach = ['internet']").unwrap();
    valid.resolve_paths(Path::new("/vms/web"));
    let socket = valid.networks[0].socket.as_deref();
    assert_eq!(socket, Some(Path::new("/vms/web/passt.sock")));
    for (wrong, place) in [
        ("tap = 'tap0', socket = '/s'", "/networks/0/socket"),
        ("backend = 'automatic', socket = '/s'", "/networks/0/socket"),
        // The program at the socket already publishes its ports.
        (
            "backend = 'user', socket = '/s', ports = ['80:80']",
            "/networks/0/ports",
        ),
    ] {
        let error = spec(wrong).unwrap_err();
        assert_eq!(error.pointer(), place, "{error}");
    }
}
