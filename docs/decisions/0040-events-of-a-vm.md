# 0040: VM event stream

**Context.** A client that wanted to know when a VM stopped had to poll. Clients need a
stable event stream. The control thread serves all clients, never blocks, and can open nothing once
a guest runs.

**Choice.**

- **`GET /v1/vms/{vm}/events` responds with Server-Sent Events.** Every HTTP client can read them,
  including `curl`, and the standard defines how to reconnect: with `Last-Event-ID`.
- **A client receives the history first**, starting from VM creation. It can therefore create a VM,
  start it and then follow it, with no gap in which events are lost.
- **The last 256 events are retained.** A client that missed older events receives an event of type
  `missed`, and should then query the VM. The log is the only copy: a client that does not read
  costs one event of memory, and nothing blocks on it.
- **An event is a single document**, with a number, a timestamp and a `type`. New types are added
  over time, and a client ignores those it does not know. The SDK provides `Change::Unknown` for
  them.
- **Event numbers increase over the lifetime of a name.** Each number is the time in milliseconds,
  or the previous number plus one. A stopped VM starts again in a new process, which has no record
  of earlier events, and a client that reconnects with a number from the previous process still
  misses nothing.
- **The stream ends when the VM is deleted** or its process exits. `kiln events` exits when the VM
  stops.
- **Every state change is recorded in one place**, by comparing the state before and after.
  No change can therefore be missed, whatever caused it: a client, a signal or the guest.

**Not done.** Event delivery over vsock or webhooks: a client can forward events.

**Known limits.** A follower occupies one of a server's 64 connections. If the host clock is set
back while a VM is stopped, the event numbers of its next process can be lower.

**Open.** Devices, snapshots and migrations will add their event types when they are implemented.
