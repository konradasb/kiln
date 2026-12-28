# 0159: Test environments

[0182](0182-lab-host-in-a-private-file.md) makes `lab` a private setting of each developer, and
lets `local` run the tests.

**Context.** Kiln has benchmarks only from the lab host, whose Pentium Silver J5040 is far from
the processors of a server. AMD and aarch64 have functional tests, but no benchmarks. TSC scaling,
shadow stacks, AMX and SVE have no host at all. Firecracker runs its performance tests on 13
bare-metal instance types of EC2.

`xtask` has grown around the lab host. `bench` and `lab test` accept a host, the Mac has a
subcommand with flags for each task, and every task checks the other services of the lab host. An
AWS host fits none of these.

**Choice.**

- **Bare-metal hosts on AWS**, in an account of their own: Intel, AMD, Graviton and, for release
  0.6, a host with GPUs. [`lab/infrastructure/aws`](../../lab/infrastructure/aws/README.md) contains
  the permanent resources and the cost limits.
- **The lab host remains the default** for tests, fuzzing and benchmarks during development. AWS
  hosts are for the benchmarks of a release, and for tests of hardware that no other host has.
- **OpenTofu manages only permanent resources.** `xtask` starts and terminates hosts with the `aws`
  command.
- **An environment is a value, not a subcommand.** Each task accepts `--on <environment>`:

  | Environment | Host | Lifetime |
  |---|---|---|
  | `lab` (default) | a permanent host with other services | permanent |
  | `mac` | a Linux VM on the development machine | one run |
  | `aws-intel`, `aws-amd`, `aws-arm` | a bare-metal instance | one run |
  | `aws-gpu`, for PCI passthrough | a bare-metal instance with GPUs | one run |
  | `local` | this Linux machine, for `fuzz` in CI | permanent |

  | Previous command | New command |
  |---|---|
  | `bench --host …` | `bench --on …` |
  | `lab test`, `lab mac` | `test --on …` |
  | `lab fuzz`, `lab mac --fuzz`, `fuzz` | `fuzz --on …` |
  | `lab guides`, `lab mac --guides` | `guides --on …`, now `test-guides --on …` |
  | `lab sync`, `lab health` | `host sync`, `host check` |
  | `tests` | `build --tests` |
  | | `host list`, `host stop` |

- **A task describes a job, and the environment runs it.** A job consists of files, a script or a
  benchmark, and directories with results. The environment copies the files, runs the program from
  the lab directory, and copies the results to `.lab/results/<environment>/`, also after a failure.
  Only the environment knows about SSH, the VM on the Mac or limits.
- **An unsuitable environment is an error with a reason.** `bench` refuses `mac`, whose exits to KVM
  are too slow for a comparison. `local` runs only `fuzz`, because the tests run as root and change
  settings of the host.
- **A task owns the AWS host that it starts.** All programs are built before the start, and the host
  is terminated as soon as the results are copied. No command starts a host that waits for tasks.
- **A guard terminates the host.** The guard is another process, which waits for the end of a pipe
  from the task. The kernel closes the pipe when the task ends for any reason, including Ctrl-C and
  SIGKILL. The guard finds the host by its client token, so it also finds a host whose launch the
  task did not see. Three limits remain if the development machine fails: the host powers off after
  4 hours, the expiry function terminates it after 8 hours, and the budget sends alerts.
- **An environment defines its own rules:** architecture, CPUs, priority, memory limit, preparation
  and health check. The limits that protect other services apply only to permanent hosts. These
  services are checked before and after each job.
- **Only spot instances**, in the cheapest zone with free capacity. If no zone has capacity, the
  task fails. An interruption by AWS is an error of its own, and the series is repeated.
- **Each result names its environment**, and `docs/BENCHMARKS.md` reports each host separately. All
  VMMs of a comparison run on the same host, interleaved, as before
  ([0006](0006-how-benchmarks-compare-vmms.md)).

**Why.** With a subcommand for each environment, the number of commands is the product of tasks and
environments. With a value, a new environment changes no task. The jobs also replace the code that
each task had for the Mac.

**Rejected.**

- *OpenTofu for the hosts.* A crashed run leaves a host in the state, and the host costs money until
  the next `destroy`.
- *A subcommand `cloud`.* It would duplicate `bench`, `lab test`, `lab fuzz` and `lab guides`.
- *Virtual instances with nested virtualization.* They cost less, but each exit to KVM is slower, so
  their benchmarks say little about a server.
- *Several providers.* An AMD server costs under a tenth at Cherry Servers, but a run lasts hours,
  so the difference is less than the work for a second provider.
- *A fallback to on-demand instances.* They cost two to three times as much, and no run is urgent.
- *A handler for signals instead of the guard.* It cannot handle SIGKILL or a crash.
- *`host start` for several tasks.* A forgotten host costs up to $188 per day, and a new host is
  ready within minutes.
- *The AWS SDK for Rust.* `xtask` needs few API calls, and the SDK adds an async runtime.

**Consequence.** Benchmarks on AWS cost money: six hours on each of the three hosts cost about $74
on demand. The user has approved short runs for benchmarks and for tests that need the hardware, if
each host is terminated immediately afterwards.
