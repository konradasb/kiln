# 0257: Tests on other host kernels

**Context.** Kiln supports hosts from Linux 6.1, and uses features of kernels up to 6.12 if the host
has them ([versions](../versions-and-support.md#host-kernels)). The tests ran only on the kernels of
the lab host and of the CI runners. Runs by hand on Linux 6.1, 6.12, 6.18 and 7.3 found errors that
no other test had shown, but nobody repeats such runs for each change.

**Choice.**

1. **The tests run in a VM whose kernel is the host kernel for them.** `cargo xtask test --on lab
   --kernel VERSION` starts it on a lab host with nested virtualization. The lab host needs neither
   a reboot nor another kernel.
2. **Kiln runs this VM.** The task already copies `kiln` to the lab host, and the run also tests
   nested virtualization, a shared directory and a VM with 6 GiB of memory for some minutes.
3. **The disk and the init script are those of the VM on a Mac** ([0159](0159-test-environments.md)).
   Only the kernel packages differ, so both VMs run the same script with the same tools.
4. **The kernels are packages of Debian from snapshot.debian.org**, pinned by their checksums. This
   archive keeps every version, while the usual mirrors delete old ones. The versions change only
   with a commit.
5. **A list in the source code names the tests that cannot pass**, each with its reason and the first
   tested kernel on which it passes. An entry requires a cause outside of Kiln. Other failures stay
   unexpected until they are fixed or explained.
6. **Listed tests run, and a pass is reported but is no failure.** Two of them depend on the clock of
   the nested VM, and pass in some runs.
7. **A program that ends early is an unexpected failure**, even if all of its failed tests are listed.
   The remaining tests have no result.
8. **Another process removes the VM**, as for AWS hosts. All processes are in one systemd scope with a
   fixed name, and all files in one directory, so the cleanup needs no state of the task.

**Limits.**

- Guests in a nested VM are slower. The results say nothing about performance.
- A failure can be an error of nested KVM instead of the tested kernel. The kernel of the lab host is
  always the outer one.
- The tests cover x86-64 only. KVM on aarch64 has nested virtualization only on recent processors.

**Rejected.**

- **Tests that skip themselves on older kernels.** A skipped test looks like a success, and the
  condition could hide an error of the detection in Kiln.
- **Kernels of our own**, built from the releases of kernel.org. A build takes much longer than a
  download, and users run the kernels of distributions, with their configuration and backports.
- **A reboot of the lab host into each kernel.** It interrupts the other services of the host, and a
  kernel that does not boot needs somebody at the machine.
- **AWS hosts with other distributions.** They cost money for each run, and offer only the kernels of
  their images.
