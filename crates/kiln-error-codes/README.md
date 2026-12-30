# kiln-error-codes

Stable error codes, with their descriptions.

**Used by** all crates that report errors to users, such as `kiln-api` and `kiln-command-line` ·
**Any operating system** · **No `unsafe`**

## The problem

An error message such as `Permission denied (os error 13)` does not help a user. It does not say
which operation failed, or what to do about it. A program that has to react to the error is worse
off, because it can only compare the text of the message, which changes between versions.

Kiln therefore gives an error a code, and each of the more than 100 codes has an explanation:

```console
$ kiln explain KILN-E0403
KILN-E0403: A disk is in use

Another VM has the file open as a disk, and at least one of the two VMs would write to it. The
guests would corrupt each other's data. ...
```

## How it works

[docs/errors.md](../../docs/errors.md) is the only source of the explanations. This crate embeds the
file into the `kiln` program at build time:

```mermaid
flowchart LR
    page["docs/errors.md"] --> crate["kiln-error-codes"]
    crate --> explain["kiln explain<br>(works offline)"]
    crate --> api["API errors<br>(code, title, URL)"]
    page --> website["documentation"]
```

- **A code never changes its meaning,** and is never reused. Programs can rely on it.
- **The number shows the area:**

  | Codes | Area |
  |---|---|
  | 01xx | the host |
  | 02xx | the spec of a VM |
  | 03xx | the state of a VM |
  | 04xx | devices and the kernel |
  | 05xx | snapshots and forks |
  | 07xx | requests to the API |
  | 08xx | the jail |
  | 09xx | a running guest |
  | 10xx | remote access |
  | 11xx | container images |
  | 99xx | bugs in Kiln |

- **Only errors that a user can act on have a code.** The library crates have their own detailed
  error types. `kiln-spec` and `kiln-vmm` assign the codes.

**A new code** needs an entry in `lib.rs` and a section in `docs/errors.md`, with a title, the
causes and a solution. The tests of this crate fail if one of them is missing.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 and Cloud Hypervisor 55.0 return error messages without codes.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | the list of codes, and their text form |
| `page.rs` | the parser for `docs/errors.md` |

The codes are also defined in the Go, Python and TypeScript SDKs.

## Tests

```bash
cargo test -p kiln-error-codes
```

The tests compare the list of codes with the sections of the page, and check that no number is used
twice.

## Design decisions

- [0018](../../docs/decisions/0018-error-codes-and-their-page.md): the codes and their page
