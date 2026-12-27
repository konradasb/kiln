# 0023: VM lifecycle

**Context.** Running and stopped machines are different types (decision 0021). The API and the command
line learn only at run time which operation is requested on a VM, so something has to hold a machine
in any state.

**Choice.**

- `kiln_vmm::Vm` has four states: created, running, paused and stopped. `act` starts, pauses or
  resumes it. An action that the current state does not allow returns an error with a code. An action
  that would change nothing succeeds.
- **Pausing halts the vCPUs and nothing else.** Devices complete the guest's outstanding requests. A
  snapshot will also ask the devices for their queues, as described in decision 0009, but a user who
  pauses a VM must not wait for a slow disk.
- A stopped VM keeps its spec and the reason it stopped.
- Every VM has a name. If the user did not provide one, it is `vm-` followed by eight random digits.

**Later.** A stopped VM can be started again with the same machine: see decision 0043.
