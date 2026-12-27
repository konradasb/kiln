//! Tests of the conversion of flags to a spec.

use clap::Parser;
use kiln_error_codes::ErrorCode;
use serde_json::json;

use super::*;

/// A program with only these flags.
#[derive(Debug, Parser)]
struct Program {
    #[command(flatten)]
    flags: SpecFlags,
}

fn put_over(spec: Value, flags: &[&str]) -> Result<Value, Failure> {
    let program = Program::try_parse_from([&["kiln"], flags].concat()).unwrap();
    let spec = VmSpec::from_value(spec).unwrap();
    let spec = program.flags.put_over(spec)?;
    Ok(serde_json::to_value(spec).unwrap())
}

#[test]
fn flags_can_describe_a_whole_vm() {
    let spec = put_over(
        json!({}),
        &[
            "--name=web",
            "--kernel=vmlinux",
            "--initramfs=initramfs",
            "--arguments=console=ttyS0",
            "--extra-arguments=-- -c true",
            "--cpus=2",
            "--memory=1GiB",
            "--disk=rootfs.ext4",
            "--disk=path=data.img,read_only=true",
            "--net=tap0",
            "--net=tap=tap1,mac=02:00:00:00:00:01",
            "--net",
            "--share=src",
            "--share=path=/srv,tag=data,read_only=true,extended_attributes=true",
            "--vhost-user=type=block,socket=disk.sock,queues=4",
            "--pmem=root.ext4",
            "--pmem=path=tools.ext4,read_only=true",
            "--host-device=0000:01:00.0",
            "--host-device=address=c1:00.1,id=nic",
            "--vsock=vm.sock",
            "--serial=output=file,path=console.log",
            "--set=cpu.performance_counters=true",
        ],
    );
    let spec = spec.unwrap();
    for (pointer, expected) in [
        ("/name", json!("web")),
        ("/boot/kernel", json!("vmlinux")),
        ("/boot/initramfs", json!("initramfs")),
        ("/boot/arguments", json!("console=ttyS0")),
        ("/boot/extra_arguments", json!("-- -c true")),
        ("/cpu/count", json!(2)),
        ("/cpu/performance_counters", json!(true)),
        ("/memory/size", json!("1GiB")),
        ("/disks/0/path", json!("rootfs.ext4")),
        ("/disks/0/read_only", json!(false)),
        ("/disks/1/path", json!("data.img")),
        ("/disks/1/read_only", json!(true)),
        ("/networks/0/tap", json!("tap0")),
        ("/networks/1/mac", json!("02:00:00:00:00:01")),
        ("/networks/2/backend", json!("automatic")),
        ("/shares/0/path", json!("src")),
        ("/shares/1/tag", json!("data")),
        ("/shares/1/read_only", json!(true)),
        ("/shares/1/extended_attributes", json!(true)),
        ("/vhost_user/0/type", json!("block")),
        ("/vhost_user/0/socket", json!("disk.sock")),
        ("/vhost_user/0/queues", json!(4)),
        ("/pmem/0/path", json!("root.ext4")),
        ("/pmem/1/path", json!("tools.ext4")),
        ("/pmem/1/read_only", json!(true)),
        ("/host_devices/0/address", json!("0000:01:00.0")),
        ("/host_devices/1/address", json!("0000:c1:00.1")),
        ("/host_devices/1/id", json!("nic")),
        ("/vsock/socket", json!("vm.sock")),
        ("/serial/output", json!("file")),
        ("/serial/path", json!("console.log")),
    ] {
        assert_eq!(spec.pointer(pointer), Some(&expected), "{pointer}");
    }
}

#[test]
fn a_flag_selects_firmware() {
    let spec = put_over(json!({}), &["--firmware=CLOUDHV.fd"]).unwrap();
    assert_eq!(spec.pointer("/boot/firmware"), Some(&json!("CLOUDHV.fd")));
    assert_eq!(spec.pointer("/boot/kernel"), None);
}

#[test]
fn flags_override_the_fields_of_a_file_and_extend_its_lists() {
    let file = json!({
        "boot": { "kernel": "a" },
        "cpu": { "count": 4 },
        "memory": { "size": "2GiB" },
        "disks": [{ "path": "first" }],
        "vsock": { "cid": 7, "socket": "a.sock" },
    });
    let flags = [
        "--kernel=b",
        "--memory=1GiB",
        "--disk=second",
        "--vsock=b.sock",
        "--set=disks.0.read_only=true",
    ];
    let spec = put_over(file, &flags).unwrap();
    for (pointer, expected) in [
        ("/boot/kernel", json!("b")),
        ("/cpu/count", json!(4)),
        ("/memory/size", json!("1GiB")),
        ("/disks/0/path", json!("first")),
        ("/disks/0/read_only", json!(true)),
        ("/disks/1/path", json!("second")),
        ("/vsock/cid", json!(7)),
        ("/vsock/socket", json!("b.sock")),
    ] {
        assert_eq!(spec.pointer(pointer), Some(&expected), "{pointer}");
    }
}

#[test]
fn an_error_in_a_flag_names_the_field_of_the_spec() {
    for (flag, code) in [
        ("--memory=512", ErrorCode::InvalidValue),
        ("--disk=read_only=true", ErrorCode::MissingField),
        ("--disk=path=a,readonly=true", ErrorCode::UnknownField),
        ("--set=cpus.count=2", ErrorCode::UnknownField),
        ("--set=disks.0.path=a", ErrorCode::InvalidValue),
        ("--set=cpu=2", ErrorCode::InvalidValue),
        ("--serial=nowhere", ErrorCode::InvalidValue),
    ] {
        let failure = put_over(json!({}), &[flag]).unwrap_err();
        assert_eq!(failure.code, code, "{flag}: {failure}");
    }
}

#[test]
fn a_flag_without_a_value_for_a_field_is_refused() {
    for flag in ["--disk=path=a,read_only", "--set=cpu.count"] {
        let error = Program::try_parse_from(["kiln", flag]).unwrap_err();
        assert!(
            error.to_string().contains("is not a field with a value"),
            "{error}"
        );
    }
}
