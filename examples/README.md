# Example applications

Each directory contains a small application that solves one problem with Kiln, and uses one of the
[SDKs](../docs/sdk/README.md). The code is meant to be copied. A test runs each application with real
guests before every release.

| Application | Language | What it shows |
|---|---|---|
| [Code sandbox](code-sandbox) | Python | An HTTP service that runs each untrusted program in a fork of a warm VM, with limits for time, memory and output, no network, and an optional [jail](../docs/jail.md) |
| [CI runner](ci-runner) | Go | A pipeline whose jobs run in parallel in forks of one prepared VM, with logs, output files and an egress allowlist |
| [Function service](function-service) | TypeScript | HTTP functions that are restored from [snapshots](../docs/snapshots.md) on demand, and end when they are idle |

They depend only on the SDK and the standard library of the language. Shorter examples of single
tasks are in the [SDK guide](../docs/sdk/README.md) and the [cookbook](../docs/cookbook.md).

## Preparation

The applications need Linux with `/dev/kvm`. Clone the repository, and download Kiln and the guest of
the [quick start](../README.md#quick-start) into it:

```bash
git clone https://github.com/konradasb/kiln && cd kiln
releases=https://github.com/konradasb/kiln/releases/latest/download
curl -fsSL $releases/kiln-$(uname -m).tar.gz | tar -xz
curl -fsSL $releases/kiln-guest-$(uname -m).tar.gz | tar -xz
export PATH="$PWD/kiln:$PATH"
```

The commands in the README of each application continue in this directory. The guest contains Python
and the [guest agent](../docs/guest-agent.md). For your own image, [install the
agent](../docs/guest-agent.md#guest-installation).

## Choice between forks and snapshots

| | Forks | Snapshots |
|---|---|---|
| Used by | code sandbox, CI runner | function service |
| Source | a VM that exists for as long as the service | files, so the source VM is gone |
| Best for | many short runs from one state | many different states, of which few are in use |

In both cases the VMs of one source share memory, and must therefore belong to [one
tenant](../docs/threat-model.md#a-family-of-forks-is-one-tenant).

## Tests

`cargo xtask check` runs the lints and the unit tests of all applications, which need no KVM.
`cargo xtask test` runs the tests with real guests: `labtests` in Python and TypeScript, and
`kvm_test.go` in Go.
