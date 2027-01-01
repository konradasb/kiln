# Verifying a release

Each file is signed together with a statement of its build provenance (SLSA provenance): the commit
it was built from, the workflow that built it, and the fact that it was built on a GitHub-hosted
runner. A single command of the [GitHub CLI](https://cli.github.com) checks both the signature and
the provenance:

```console
$ gh attestation verify kiln-x86_64.tar.gz --repo konradasb/kiln \
    --signer-workflow konradasb/kiln/.github/workflows/release.yaml \
    --source-ref refs/tags/v1.0.1
```

Verification fails if:

- a single byte of the file differs;
- someone else, or another workflow, produced the file;
- the file was built from anything other than that tag.

Replace the version with that of your download. The command needs a login with `gh auth login`,
because it requests the signature from GitHub. The release also contains the signatures, in the file
`kiln.sigstore.json`. With `--bundle kiln.sigstore.json`, the command needs no account. To verify
offline, also add `--custom-trusted-root` with the earlier output of `gh attestation trusted-root`.

`SHA256SUMS` only checks that a download is complete: `sha256sum --check --ignore-missing
SHA256SUMS`. Anyone who can replace a release file can also replace `SHA256SUMS`.

## Basis of trust

- **There is no signing key to steal.** [Sigstore](https://www.sigstore.dev) issues the workflow a
  certificate valid for ten minutes, and every signature is recorded in a public log.
- **The tested files are the published files.** The workflow builds the files once, runs through the
  quick start with them, then signs and publishes those same files. In parallel, all tests for that
  commit pass on Intel and AMD processors, using separate builds.
- **Build steps cannot sign.** Signing is a separate job that builds nothing. It compares the files
  with the checksum from the build job, and runs none of them.
- **Releases are built without caches** from the release commit, a pinned compiler, pinned container
  images and sources whose checksums are in the repository. The exception is the Alpine and Debian
  packages: they are the newest in their respective distribution release and are signed by those
  projects. The `packages` file beside the guest lists the packages it contains.
- **Packaging is reproducible.** The same programs, kernel and Alpine packages result in the same
  archives and packages. A build of the programs on another machine is not identical: the programs
  contain the paths of its Rust toolchain and of the sources of their dependencies.
