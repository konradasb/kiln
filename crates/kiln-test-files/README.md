# kiln-test-files

Temporary files and directories for tests.

**Used by** the tests of most crates · **Any host** · **No `unsafe`**

| Item | Purpose |
|---|---|
| `TestDirectory` | A new directory for one test. It is removed with its content when the test ends, also after a failure. `new_in` chooses the parent, for tests that need a certain filesystem |
| `unused_path` | A path for a file that the test creates and removes itself, such as a socket |
| `unlinked_file` | An open file with a given content and without a path, so nothing has to be removed |

By default, the files are in the directory for temporary files of the system, which the environment
variable `TMPDIR` changes. Each name contains the process ID and a number, so tests can run in
parallel, in one process or in several. Names that a killed process with the same ID has left are
skipped. The names are also short, because the path of a Unix socket has at most 107 bytes on Linux,
and 103 on macOS.

A test that is killed leaves its directory behind. Its name starts with `kiln-` and the name that
the test has chosen.

The files that tests need from a lab host, such as a guest kernel, are in
[`kiln-lab-files`](../kiln-lab-files/README.md).
