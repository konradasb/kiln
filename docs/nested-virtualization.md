# Nested virtualization

A guest can run VMs itself, for example to test a hypervisor, to run an Android emulator, or to use
Kiln in a CI job that runs in a VM. This is off by default:

```sh
kiln run -f vm.toml --set cpu.nested_virtualization=true
```

## Configuration

In the spec:

```toml
[cpu]
nested_virtualization = true
```

The reference lists the [fields of the processor](vm.schema.json#cpu).

The guest then has the virtualization instructions of the host's processor: VMX on Intel, and SVM on
AMD. Its kernel needs KVM or another hypervisor. With Linux, check that `/dev/kvm` exists in the
guest.

## Requirements

- **An x86-64 host.** On aarch64, the VM is not created.
- **KVM with nested virtualization**, the default since Linux 4.20. Otherwise, creating the VM fails
  with [`KILN-E0419`](errors.md#kiln-e0419). `kiln version --output json` lists the feature
  `cpu.nested-virtualization` if the host offers it.

## Snapshots and forks

A snapshot contains the state of the nested guests. They continue after a restore, and
[incremental snapshots](snapshots.md) contain the memory that they changed.

- **The host of the restore must offer the same capabilities to nested guests.** They differ between
  processor models and versions of KVM. Otherwise the restore fails with
  [`KILN-E0501`](errors.md#kiln-e0501).
- **A [CPU profile](cpu-profiles.md) with `level` or `features` cannot be combined with nested
  virtualization**, because Kiln has no names for these capabilities. A profile that only hides
  features can.

## Performance

A nested guest is slower than an ordinary guest, mainly in operations that cause VM exits, such as
device accesses. Both hypervisors handle each of these exits. On a host with an Intel Pentium Silver
J5040 and Linux 6.12, a VM with 256 MiB of memory started, booted Linux and rebooted in 235 ms
within a VM, and in 146 ms directly on the host (medians of 10 and 40 runs).

The setting itself does not change the boot time of the outer VM.

## Security

**Enable nested virtualization only for guests that need it.** KVM then emulates the virtualization
instructions, and combines the control structures and page tables of the guest with its own. All of
this code runs in the host kernel on input from the guest. It has had vulnerabilities with which a
guest could access the memory of the host, such as CVE-2021-3653 and CVE-2021-3656 on AMD.

Without the setting, the guest cannot reach this code: KVM rejects the instructions, even if the
guest ignores the description of its processor.

## Internals

| Crate | Content |
|---|---|
| [`kiln-cpu`](../crates/kiln-cpu/README.md) | the features and registers of vCPUs |

Decision records:

- [0122](decisions/0122-nested-virtualization-on-request.md): Nested virtualization on request
