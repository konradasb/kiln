# kiln-test-guest

Init program of the guest used by tests and benchmarks.

**Runs in** the guest, as process 1 · **Linux only** · **No `unsafe`**

## The problem

A benchmark of boot times must measure the VMM, and not the services of a Linux distribution. All
VMMs in the comparison should also boot the same guest. An integration test needs a way to run
commands in the guest.

This program does both. It replaces the init process of the guest image, which is normally systemd
or a similar program.

## How it works

The kernel starts the init process after the boot. This program then performs three steps:

1. **It writes `KILN-GUEST-BOOTED` to the console,** before any other work. The benchmark harness
   measures the time until this line appears.
2. **It mounts the usual file systems:** `/proc`, `/sys`, `/tmp` and `/run`.
3. **It serves commands on vsock port 1024.** The host sends a shell command in one line. The guest
   returns the output, and then a line with the exit code:

   ```text
   host:  uname -r
   guest: 6.18.53
   guest:
   guest: exit 0
   ```

The command `ping` returns `exit 0` without starting a process. The benchmarks use it to determine
when a restored guest responds.

**Network latency.** The image contains no common tool for latency measurements. The program
therefore has its own: `kiln-test-guest latency serve ADDRESS` returns each received byte, and
`kiln-test-guest latency measure ADDRESS SECONDS` prints the distribution of the round-trip times as
JSON.

**Not for production.** The command port accepts connections from everyone, including other programs
in the guest. The agent for production is [`kiln-agent`](../kiln-agent).

## Code map

| File | Contents |
|---|---|
| `init.rs` | the init process |
| `commands.rs` | the command protocol |
| `latency.rs` | the latency measurement |

`guest/` in the root of the repository contains the build of the kernel and the image.

## Tests

```bash
cargo test -p kiln-test-guest
```

All integration tests with Linux guests use this program too.
