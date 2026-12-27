# 0143: No random seed for x86-64 guests

On aarch64, the device tree contains a random seed for each boot ([0115](0115-aarch64-machine.md)).
The x86-64 boot protocol of Linux has an equivalent: `SETUP_RNG_SEED`, an entry in the `setup_data`
list of the zero page. Kiln does not provide this entry.

- **The CPU already provides the seed.** Linux credits the output of RDRAND by default. On the lab
  host, the random number generator of a guest was initialised 2.6 ms after the start of the kernel.
- **Without RDRAND, the generator is still ready before the first program.** With `nordrand` and
  both CPUID flags cleared, it was initialised after 191 ms, and `init` started after 242 ms. The
  total boot time did not change: 247 ms without RDRAND and 256 ms with it (one boot each, Intel
  Pentium J5040, Linux 6.18.53, serial console at the default log level).
- **PVH has no field for it.** Linux builds its own zero page for a PVH boot, without a `setup_data`
  list. Kiln boots an ELF kernel over PVH if the kernel supports it, so the seed would reach only
  the other kernels.

Every VM also has a virtio entropy device, from which Linux reads random numbers of the host later
in the boot.
