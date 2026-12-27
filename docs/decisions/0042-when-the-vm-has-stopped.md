# 0042: On-stop behaviour

**Context.** Some programs start one process per VM and wait for it to exit. Others
query the API for how a VM ended, and need the process to still be running.

**Choice.**

- **`lifecycle.on_stop` is `exit` or `stay`**, and applies however the VM ends: guest shutdown,
  crash or kill.
- **The end reason is reported in both modes.** A process that stays reports it in the VM document.
  A process that exits sends the `stopped` event to all subscribers, answers all pending requests,
  prints the reason and returns an exit code. The code is 0 if the guest or a client requested the
  stop. Otherwise it is the error's exit code, as with `kiln run`.
- **The default depends on who owns the process.** `kiln run` defaults to `exit`, since its user
  sees the console and gets the exit code. A server defaults to `stay`, since its clients may ask
  later.
- **A background VM cannot use `exit`.** `kiln ps` shows how the VM ended, and only the VM process
  has that information. `kiln create` and `kiln run --detach` therefore reject `exit` instead of
  ignoring it.
- **`kiln run` with `stay`** returns the terminal when the guest ends, then waits for Ctrl-C or
  `kiln rm`.
