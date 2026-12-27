# 0032: A self-jailing process

**Context.** A guest that escapes its VM has the privileges of the process that runs it. Those
privileges must be minimal. A platform may start each VM in a root directory that it has
populated beforehand, and track the VM by the PID of the process that it started.

**Choice.**

- **`kiln jail` jails itself, then re-executes Kiln as `kiln serve`.** The PID remains the one the
  caller got. Nothing that root had in memory survives, and there is only one program to install.
- **The root is entered first and populated afterwards.** An earlier VM may have left links in it.
  From inside the root, they cannot lead root to a host file.
- **Existing contents stay.** Kiln only adds device nodes and the socket directory. It removes
  nothing, neither the root nor the control group. Their creator knows when they are no longer
  needed.
- **The program is not copied into the root.** It is executed through a file descriptor opened
  outside the root. Nothing in the jail therefore has to be executable, and the mount forbids
  execution.
- **No PID namespace.** Only a child can be in a new one, so the PID would change. Other processes
  are out of reach anyway if each VM has its own user, as the help requests, and no filter for a
  guest's threads allows a system call that reaches another process.
- **The network is empty unless a namespace is named.** Kiln creates no tap devices.
- **Control group limits are passed through unchanged**, such as `memory.max=1G`. Kiln-specific
  names would have to keep up with every new kernel.
- **All capabilities are dropped, from every set**, along with the groups, the environment and the
  caller's open files. No program can grant new ones.
- **`/dev/userfaultfd` is in the jail.** Without it, a guest starts only once its images are loaded
  (0031), and lazy restore will need it. It lets a process stall the kernel in the middle of a
  copy, which has helped to exploit Linux bugs before. The filters allow none of a guest's threads
  to open it. Users who do not want it can put a file of another type in its place, and Kiln then
  loads the images first.
- **A file that reaches its size limit does not end the VM.** Linux would kill the process, and a
  guest can fill its console log file. The signal is blocked, so only the write fails.

**Costs.** One unsafe call, `close_range`, for which neither `rustix` nor `nix` has a safe
function. `libc` and `nix` in `kiln-jailer`, the latter for `execveat` and `unshare`.

**Proof.** Tests on the lab host inspect a jailed process from outside: its PID, user,
capabilities, namespaces, mounts and limits, with a guest booting in it. One test uses a root
containing a link that points outside it.
