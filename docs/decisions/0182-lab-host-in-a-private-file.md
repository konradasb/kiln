# 0182: Lab host in a private file

**Context.** A named private server was the default environment of `cargo xtask test`, `fuzz`,
`guides` and `bench` ([0159](0159-test-environments.md)). Its address was part of the source. A
contributor who ran `cargo xtask test` therefore got an SSH connection as root to an address in
their own network. `local` refused to run the tests.

**Choice.**

- **The environment `lab` has no built-in address.** The file `lab/host.json` describes the host:
  SSH destination, architecture, CPUs and, for a host with another purpose, a memory limit and the
  services that must stay active. Git ignores the file. `lab/host.example.json` is a complete
  example, and a test parses it.
- **The default depends on the machine:** `lab` if the file exists, otherwise `local` on Linux and
  `mac` on a Mac. AWS hosts are never a default, because they cost money.
- **`local` runs the tests and the guides** with the same script as a lab host. The build has no
  privileges. Only the script runs with `sudo`. A message names the directory and the document with
  the changed settings before `sudo` asks for a password.
- **The lab directory is `/var/lib/kiln-lab` here too.** Some tests run as users who cannot read the
  home directory of the developer. A directory in `/tmp` could belong to another user, who could
  then replace programs that run as root.

**Rejected.**

- *Environment variables for the host.* Five settings belong together, and a missing one would
  weaken the rules of a shared host without a message.
- *TOML.* `xtask` already has a parser for JSON.
- *Benchmarks with `local`.* A development machine has other work and a variable clock rate.
