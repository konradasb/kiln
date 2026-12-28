# Infrastructure of the maintainers

The machines on which the maintainers test and benchmark Kiln. Contributors do not need this
directory: `cargo xtask test` runs on a Linux machine with KVM or on a Mac without it.

| Path | Purpose | Used by |
|---|---|---|
| [`aws/`](aws/README.md) | the AWS account for benchmarks on server processors | `--on aws-intel`, `--on aws-amd` and `--on aws-arm` |
| `prepare-host.sh` | installs the packages for tests and benchmarks on a Debian host | each new AWS host; for a permanent host, run it by hand |
| `check-host.sh` | checks the services of a permanent host that also has another purpose | `cargo xtask host check`, and each job on such a host |

`cargo xtask` also runs `check-host.sh` on your own lab host, if its
[description](../host.example.json) has the field `shared`.
