# 0260: One host for each client

**Context.** [0255](0255-hosts-over-ssh.md) added a list of hosts, names such as `HOST/VM`, the
option `--host` and a crate that runs `kiln` on other hosts over SSH. No release contains them.
Their removal deletes about 5,400 lines.

**Choice.** Kiln is a VMM for the VMs of one host. The list of hosts and all commands that used it
are removed, and Kiln gets no graphical interface.

- **A user reaches another host with `ssh`,** and runs `kiln` there. Tools such as Ansible do this
  for many hosts.
- **A program reaches the API of a VM on another host** with a URL, through `kiln expose` or a
  gateway ([0110](0110-url-of-a-remote-vm-in-commands.md)).
- **Migration remains,** because only the VMM can move a running VM.

**Consequences.**

- A program that manages several hosts stores the host of each VM itself. Kiln has no view of all
  hosts.
- On macOS, `kiln` is again only a client for URLs, without `ps`.
