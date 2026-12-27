# 0041: Version and features

**Context.** Clients have to know whether a given Kiln supports what they need. A
version number does not tell them: the same binary can do less on a host without Landlock, or in a
jail.

**Choice.**

- **`GET /v1/version` and `kiln version --output json` return the same document:** the Kiln version,
  the API version, and the names of the features available to a VM of this process.
- **A feature name never changes its meaning.** The names are kept in a single list in the code. A
  test compares it with the table in [docs/INTERFACE.md](../INTERFACE.md), so that no feature is
  left undocumented.
- **The list describes this process, not the host.** In a jail, `network.automatic` is absent,
  because the process is not permitted to create such a network. Without KVM, the list is empty.
- **A server detects features at startup**, because a confined thread can no longer query the host.
  Every VM start pays for this detection, so Kiln queries the host without exercising the features:
  it probes `io_uring` with a zero-entry ring, and Landlock with rules that are not applied. This
  takes 0.13 ms on an Intel Pentium J5040 server. Actually trying both took 0.8 ms, a tenth of
  Kiln's startup time.
- **`has` in the SDK takes a `Feature`**, while the document carries strings, so a client can read
  the feature list of a newer Kiln.

**Known limit.** A host can still refuse something that it appeared to allow, such as the packet
rules of an automatic network. The VM's error then reports this.

**Open.** The snapshot formats and the memory server protocol will
become fields once they exist.
