# 0185: Versions and support

**Context.** Users of a VMM in production need to know which releases receive fixes, and what an
upgrade can break. The rules were incomplete, and spread over the documents of the formats.

**Choice.** [Versions and support](../versions-and-support.md) contains all rules.

- **Semantic versioning, with one version for all parts.** Only a major
  release can contain incompatible changes.
- **Fixes for vulnerabilities:** the two latest minor releases, and each minor release for at least
  six months. The policy of Firecracker is similar: at least six months, and up to one year for the
  last two. Cloud Hypervisor fixes a major release for about twelve weeks.
- **Deprecation:** at least two minor releases and six months before the removal in a major version.
- **Explicit exclusions,** such as log messages and the output for people. Without them, users would
  depend on these, and every change would be incompatible.

**Verification.** Tests run the published programs of the two latest minor releases, and then manage
their VMs, restore their snapshots and use their agents with the current program. The tests cover
commands, exit codes, environment variables, copies of directories and errors.

**Cost.** A fix for a vulnerability needs backports to up to three branches. With monthly
minor releases, six months would mean six branches, so minor releases should come at most every two
months.

**Rejected.**

- *Fixes only for the latest release.* An operator would have to accept new features in
  order to receive a security fix.
- *A long-term support release.* Too much work for the present number of maintainers.
