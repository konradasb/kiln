# 0147: Extended attributes in shared directories

**Context.** The file server ([0099](0099-shared-host-directories.md)) refused all requests for
extended attributes. Some programs in a guest need them on a shared directory:

- Package managers and `setcap` store capabilities in `security.capability`.
- An overlay file system stores its state in `trusted.overlay.*`. Linux refuses an upper directory
  on a FUSE file system without attributes, `RENAME_WHITEOUT` and whiteouts.

The host gives a meaning to the same names. A guest that sets `security.capability` on a file of the
host gives privileges to its own program there.

**Choice.** An option of each share, `extended_attributes`, which is off by default.

- **`security.*` and `trusted.*` are stored as `user.kiln.security.*` and `user.kiln.trusted.*`.**
  The host gives no meaning to `user` attributes, and the server needs no privileges to set them.
- **`user.kiln.*` of the guest gets the same prefix.** The mapping is therefore reversible. Without
  this rule, an unprivileged process of the guest could write `user.kiln.security.capability` on its
  own file, and gain the capabilities within the guest. Nested Kiln VMs work too.
- **The guest does not see the real `security`, `trusted` and `system` attributes of the host.**
- **The server removes the capabilities of a program** when its content or its owner changes. It
  promises this with `FUSE_HANDLE_KILLPRIV_V2`. The guest then asks for `security.capability` once
  for each file until it refreshes the attributes of the file, instead of before every write.
- **Whiteouts are allowed, with or without the option.** A whiteout is the character device 0:0,
  which has no driver. Linux lets every user create it. `RENAME_WHITEOUT` and `RENAME_EXCHANGE` are
  allowed too.

**Rejected.**

- *Attributes in every shared directory.* Linux stops sending requests for them only after `ENOSYS`,
  which applies to the whole file system. Every guest would pay the costs below.
- *The same names on the host.* This requires `CAP_SYS_ADMIN` and `CAP_SETFCAP` in the server, and
  gives a hostile guest control over the privileges of programs on the host.
- *A configurable mapping*, as in `virtiofsd` (`--xattrmap`). A wrong rule is a security defect, and
  no use case needs another mapping.

**Evidence.** Lab host, 25 December 2026: 2 vCPUs, 512 MiB of memory, directory on a tmpfs, medians
of 5 interleaved boots. Without the option, the results are those of the version before this change,
within their spread.

| | Before | Without the option | With the option |
|---|---:|---:|---:|
| 4 KiB direct writes, QD1 (IOPS) | 16,239 | 16,066 | 15,128 |
| 4 KiB buffered writes (IOPS) | 15,467 | 14,958 | 14,079 |
| 1 MiB buffered writes (MiB/s) | 620 | 651 | 619 |
| Creation of files of 2 bytes (files/s) | 2,564 | 2,597 | 2,174 |

The check of the server at each write causes the difference in the first two rows. The additional
request of the guest for each new file causes most of the last one.

**Known limits.**

- POSIX ACLs (`system.posix_acl_*`) are not supported.
- Symbolic links, sockets and FIFOs have no attributes, because Linux allows no `user` attributes on
  them.
- A VM without the option does not remove the capabilities of a program that it changes. This
  matters only if several VMs write to one directory and not all have the option.
