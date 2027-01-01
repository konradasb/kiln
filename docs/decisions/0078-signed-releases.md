# 0078: Signed releases and the items blocked on a public repository

**Context.** Users should be able to verify a release, with Sigstore signatures and SLSA provenance,
and to see the result of the OpenSSF Scorecard. The repository was private at the time of this
decision.

**Choice.**

- **`release.yaml` publishes the files that `kvm.yaml` built,** once the quick start has worked
  with them and all tests for the commit have passed. A tag triggers it. It stops if the tag does
  not match the program version, if there are no notes in `docs/releases`, or if no machine had an
  Intel processor or none had an AMD processor.
- **GitHub attestations** serve as both signature and provenance, and `gh` verifies both with one
  command ([instructions](../verifying-releases.md)). There is no key to manage.
- **A private repository signs nothing.** GitHub does not offer attestations for private
  repositories on this plan. `cosign` could sign the release, but it would record the repository
  name and its commits in a public, permanent log. That decision is not ours to make. Since the
  repository is public, the workflow publishes nothing without a signature.
- **A dry run** (`gh workflow run release.yaml`) performs every step except publishing, using a
  draft release that it then deletes.

**The Scorecard,** version 5.7.0, was run on a clean copy, without network access. It reported the
following issues, all fixed by this change:

- Container images were not pinned.
- Nothing proposed dependency updates (Dependabot now does, monthly).
- The security policy had no link.

The checks for dangerous workflows, token permissions, fuzzing and binaries already passed.

**The deferred items** are the first signature, publishing the
Scorecard results, CodeQL, a protected branch and immutable releases. GitHub offers none of them for
a private repository on this plan.

**After the publication of the repository** on 27 December 2026, all deferred items except the first
signature are in place:

- `codeql.yaml` analyses Rust, Go, Python, TypeScript and the workflows, for each change of the code
  and once a week.
- `scorecard.yaml` publishes the [Scorecard
  results](https://scorecard.dev/viewer/?uri=github.com/konradasb/kiln).
- `main` can be neither deleted nor force-pushed, and published releases are immutable.
