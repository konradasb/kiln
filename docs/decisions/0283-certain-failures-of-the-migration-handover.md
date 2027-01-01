# 0283: Certain failures of the migration handover

**Context.** The source of a migration releases the VM with its last message. If the connection
fails from then on, the source cannot know whether the guest runs at the destination, so it keeps
the VM paused and reports `KILN-E0522` ([0175](0175-live-migration-by-precopy.md)). A user must then
compare both hosts.

Some failures had this result although the guest certainly did not run at the destination:

- The process at the destination ended just before the release, so the source could not send it.
- The destination gave up its wait for the release after 10 s, and told nobody.

**Choice.**

- **The source continues the guest if it could not send the whole release.** It sends the message
  without a buffer. After an error, the connection has not accepted the last byte, which ends the
  line, and the source never sends it later. The destination ignores an incomplete line.
- **A destination that receives no release refuses the VM,** like one that cannot run it. If the
  source was only slow, its release crosses the refusal, and the guest continues at the source.
- **A destination removes its records, its copied overlays and its locks before it refuses a VM.**
  The source resumes the guest when the refusal arrives. A destination that was killed after the
  refusal, but before the removal, would otherwise list a second copy of the VM.
- **A source that cannot lock its disks again says so.** Another VM can have locked them after the
  release. The VM stays paused, and the error names the disk and the next step.

**Rejected.**

- *A further confirmation from the source after `taken-over`.* It moves the unknown outcome to
  another message. No number of messages removes it.
- *A resumption at the source after a time limit.* The destination can run the guest although its
  reply was lost. Two guests would then write to the same disk.
- *A question to the destination over a new connection.* The source has only the open connection of
  its client, and no address or credentials of the destination.

**Consequences.**

- The messages do not change. A source that runs Kiln 1.0 understands the additional refusal, because
  it accepts `failed` in place of every reply.
- `KILN-E0522` remains for a connection that fails after it has accepted the release, and for a source
  whose process ends during the migration.
