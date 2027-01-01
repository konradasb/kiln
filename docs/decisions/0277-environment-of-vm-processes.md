# 0277: Environment of VM processes

**Context.** A VM process is started by a command or by a program with an SDK, and inherited all
environment variables of its caller. Examples are the access key of a cloud and the token of a
deployment. The process does not need them. They stayed readable in its memory, and in that of its
file servers, of its ring server and of all children of its forks.

`unsetenv` does not change this. The system stores the variables on the initial stack, and
`unsetenv` only removes the reference to the text.

The headers for a trace collector (`OTEL_EXPORTER_OTLP_HEADERS`) often contain a credential. Only
the exporter sends them, but the VM process had read them too.

**Choice.**

- **A VM process keeps only the variables in a list**, `KEPT` in
  [`environment.rs`](../../crates/kiln-confinement/src/environment.rs), and overwrites the text of
  all others with zeros. It does so right after the start of the trace exporter, before it starts a
  thread, another process or the VM. All later forks therefore do not have the variables either.
- **The list contains what is read later**: `PATH` for passt and gvproxy, the directories of the
  user, the variables `KILN_…` of the process itself, and the settings for a backtrace.
- **The others keep their place.** `/proc/PID/environ` shows the kept variables as before, so tests
  and administrators can still find all processes with the same runtime directory.
- **Only the exporter reads the headers**, after its fork. It then removes the variables in the same
  way. A mistake in the headers ends the exporter with an error in the log.
- **This applies to `kiln serve` and to `kiln run` without a container image.** Every other VM is in
  a process of `kiln serve`. Commands that only connect to a VM keep their variables.

**Rejected.**

- *A new process with a clean environment.* `kiln run` would have to execute itself again and pass
  on its open files, and a jail contains no program for it. A caller that starts `kiln serve` itself
  would still pass everything.
- *A list of variables to remove.* Nobody knows the names of all credentials.
- *`env_clear` in the SDKs.* A caller can also start the process without them. The program of the
  caller can have set variables for Kiln on purpose, such as `KILN_IMAGES`.

**Limits.**

- The arguments of the command remain readable.
- The processes that download and convert container images keep the variables. They need those for
  proxies and certificates, and have no guest.
