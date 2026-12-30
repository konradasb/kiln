# kiln-lab-files

Paths of the guest images and programs on a lab host, and time limits and terminals for programs,
for tests.

**Used by** the tests of `kiln`, `kiln-sdk`, `kiln-boot` and `kiln-vmm` · **Any host** · **No
`unsafe`**

The tests that need KVM boot a Linux guest. `cargo xtask test` and `cargo xtask test --on mac` copy
the kernel, the root file system and the program `kiln` to the host of the tests, and set the
environment variable `KILN_LAB_DIRECTORY` to the directory of these files:

| Function | x86-64 | aarch64 |
|---|---|---|
| `lab_directory` | `$KILN_LAB_DIRECTORY` | the same |
| `lab_kernel` | `guest/vmlinux-x86_64` | `guest/Image-aarch64` |
| `lab_root_disk` | `guest/rootfs-x86_64.ext4` | `guest/rootfs-aarch64.ext4` |
| `lab_image_layer` | `guest/layer-x86_64.tar` | `guest/layer-aarch64.tar` |
| `firmware` | `firmware/CLOUDHV.fd` or `firmware/hypervisor-fw` | none |
| `kiln_program` | `programs/kiln` | the same |
| `earlier_releases` | the directories in `programs/earlier-releases` | the same |

The functions panic if the variable is not set, because a test cannot continue without the files.
Such tests have the attribute `#[ignore = "needs a lab host"]`, so `cargo test` does not run them.

`host_device` returns the first PCI device of the host that is bound to `vfio-pci`, once no other
test uses it.

`run_program`, `end_of` and `output_of` wait for a program, and kill it after 180 s. With `wait`
and `output` of the standard library, a test of a program that never exits would hang, and prevent
the other tests of its binary.

`LimitedReader` limits each read from a program, a terminal or a guest to 180 s, for tests that need
the data while the program still runs. `open_terminal` opens a terminal for a program.

[`crates/xtask/src/architecture.rs`](../xtask/src/architecture.rs) has the same file names for the
build of the images.
