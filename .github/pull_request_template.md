<!-- Do not describe an unpublished vulnerability here. See SECURITY.md. -->

## Change

<!-- What changes, and why? Link the issue: Fixes #123. -->

## Verification

<!-- Which tests cover the change? Name the host CPU and kernel for tests with KVM. A claim about
performance needs measurements before and after the change. -->

## Checklist

- [ ] `cargo xtask check` passes.
- [ ] A test fails without this change, or the change has no effect on behaviour.
- [ ] Values controlled by the guest are validated, and new `unsafe` blocks have a `SAFETY` comment.
- [ ] The documentation, the command line help and the SDKs match the new behaviour.
- [ ] The notes of the next release in `docs/releases` describe the change, if users notice it.
