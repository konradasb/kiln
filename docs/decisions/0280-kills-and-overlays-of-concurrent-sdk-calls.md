# 0280: Kills through wrappers and shared new overlays in the SDKs

**Context.** Two functions of the SDKs acted on a process or a file that was not the intended one:

- **`kill` of a launched process.** A program can start `kiln serve` with a wrapper, such as `sudo`.
  `kill` sent SIGKILL to the wrapper, which cannot pass this signal on. `kiln serve` and its guest
  continued to run.
- **Two calls of `AddDisk` with the same new overlay.** The first call creates the file, and the
  second one finds it. If the VM of the first call refused the disk, this call removed the file, also
  after the VM of the second call had accepted it. The guest then wrote to a file without a name,
  whose data was lost with the end of the VM.

**Choice for `kill`.** After `kill`, neither the VM nor the started process runs, if this is possible.
The launch ID ([0270](0270-ownership-of-processes-and-sockets-in-the-sdks.md)) shows whether the
process at the socket is the one of this launch. The SDK asks this process for its VM, with a limit of
1 s for each step:

| Process at the socket | Action |
|---|---|
| has the process ID of the started process, or none answers | SIGKILL |
| has the launch ID and a VM, but another process ID | `DELETE` of the VM, which kills the guest and ends the process. SIGKILL after 1 s |
| has the launch ID, but no VM | SIGTERM, which wrappers pass on. SIGKILL after 1 s |
| has another launch ID | SIGKILL for the started process. The other process is not changed |

All four SDKs behave the same. In Rust, where the caller has the `Child` of the standard library, the
function is the new `Client::kill`.

**Choice for overlays.** The last call that uses a new overlay removes the file, and only under two
conditions:

- **No VM uses the file, or may use it.** The SDK counts the current calls by the absolute path of the
  overlay. A call whose response was lost counts as a use.
- **The file is empty.** A VM writes the header of the overlay before it accepts a disk. A file with
  content therefore belongs to a VM, possibly of another program.

`kiln device add` applies the second condition.

**Rejected.**

- *A signal to the process group of the wrapper.* `sudo` can start a new session, and the caller may
  not be permitted to send a signal to a process of another user.
- *A signal to the process ID from `GET /v1/vms`.* The process can be in another PID namespace, or
  belong to another user.
- *SIGTERM for every `kill`.* A process that does not respond would delay the kill for no reason.
- *A file lock on the new overlay.* It would also exclude other programs, but Node.js cannot lock
  files, and network file systems differ in their semantics.
- *An error for the second call.* Two VMs can use the same overlay one after the other.

**Known limits.**

- A wrapper that passes no signals on, and whose `kiln serve` has no VM or does not respond, leaves
  this process behind. So does a VM that does not respond to `DELETE` within the limit.
- Two programs can still use the same new overlay. Between the open of the file by one program and the
  header from its VM, another program can find the file empty and remove it.
- If a VM has written the header and then refuses the disk, for example without a free PCI slot, the
  file remains. It contains no data of a guest, and the next call can use it.
