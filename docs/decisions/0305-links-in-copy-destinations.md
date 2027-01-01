# 0305: Symbolic links in the destination of a copy

**Context.** The guest agent creates copied files as root. The receiver never follows a link below
the destination ([0074](0074-the-guest-agent.md)), but the kernel resolved the path of the
destination itself, such as `/home/app/current/config`. Other users of the guest can own a directory
in this path, and replace its files by links at any time. `docker cp` also writes as root, and
resolves paths from the root directory of the container. `kubectl cp` runs `tar` in the container,
with the rights of the user of the container.

**Choice.** The agent opens one directory of the path after another, and follows each link itself:

- **A link of root is always followed,** such as `/var/run`.
- **A link of another user is followed only if the path ends in a directory of the same user.** This
  user can change the files there anyway. Deployments use such links: `current` points to the latest
  release. Two links of different users in a path are an error.
- **The agent reads the owner and the target from one open link,** so a replacement in between has no
  effect.
- **The kernel follows links in procfs.** Their text does not always describe the target:
  `/proc/PID/root` can be the root directory of a container. No user can replace them.
- **Otherwise, the copy fails** with the reason `not_permitted`, and the message contains the link.
  The operator can name the target itself.
- **A link as the last name of the path** is still replaced if it leads to a file or to nothing.

The messages of the protocol stay the same, so every version of `kiln` works with every agent. The
agent of an existing guest keeps its behaviour until it is replaced.

**Rejected.**

- *No links at all,* as with `RESOLVE_NO_SYMLINKS` of `openat2`. Copies to `/var/run` or `/bin` would
  fail in most distributions.
- *The file system user ID of the owner of the directory.* The copy would have other owners and
  permissions than before, and could fail in directories that root can write to.
- *The same check for the source of a copy.* The operator receives this copy, and can read every
  file of the guest anyway.
- *The same check on the host.* `kiln cp` has only the rights of its caller there, like `cp`.
