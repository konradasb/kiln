# Lab

Scripts, images and infrastructure for tests, fuzzing and benchmarks. `cargo xtask` runs most of
them. The [README of `xtask`](../crates/xtask/README.md) describes the tasks and the machines on
which they run.

| Path | Contents | Needed by |
|---|---|---|
| [`test-scripts/`](test-scripts) | the scripts that run tests, fuzz targets and guides | contributors and CI |
| [`test-vm/`](test-vm) | the disk and the init script of the Linux VMs in which tests run | the next two |
| [`mac-vm/`](mac-vm) | the launcher of the VM with KVM for tests on a Mac | contributors with a Mac |
| [`nested-vm/`](nested-vm) | the VM for tests with another host kernel, `cargo xtask test --kernel` | contributors with a lab host |
| [`proofs/`](proofs) | the image with Kani for `cargo xtask prove` | contributors and CI |
| [`infrastructure/`](infrastructure/README.md) | AWS hosts and the care of permanent lab hosts | maintainers |
| [`host.example.json`](host.example.json) | an example of `host.json`, the description of your own lab host | contributors with a lab host |

Git ignores `host.json`, because it contains the address of a private machine.

## Test scripts

`cargo xtask` runs these scripts on the machine that the option `--on` selects:

| Script | Task |
|---|---|
| `run-tests.sh` | `cargo xtask test`, `cargo xtask coverage` |
| `run-fuzzers.sh` | `cargo xtask fuzz` |
| `follow-guide.sh` | `cargo xtask test-guides` |
| `try-distributions.sh` | `cargo xtask distributions`, `cargo xtask cloud-images` |

`cargo xtask` also uses `run-in-container.sh`, which runs a Linux binary on a Mac. The other scripts
are independent of `xtask`:

| Script | Purpose |
|---|---|
| `move-guest.sh` | moves a guest between hosts with different processors, in the workflow `kvm.yaml` |
| `soak.py` | searches for leaks for hours |
| `interruptions.py` | kills commands and VM processes at random moments, and searches for damage and leaks |
| `measure-image-start.sh` | measures the start of a container image with `kiln run` |
