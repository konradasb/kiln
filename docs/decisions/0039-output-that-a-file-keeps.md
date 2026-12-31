# 0039: Size limit for console log files

**Context.** The console output of a background VM goes to `console.log` in the runtime directory,
which is held in memory. A guest could therefore exhaust the host's memory. The usual solution is
log rotation, but no VM thread can open or rename a file once the guest is running
([decision 0037](0037-what-threads-may-do-with-paths.md)).

**Choice.**

- **Hole punching discards the oldest output.** Kiln punches a hole in the file
  (`FALLOC_FL_PUNCH_HOLE`), and the hole takes no space. The file's apparent size grows
  indefinitely, and the remaining data keeps its offsets. A reader such as `kiln logs --follow`
  therefore continues from its current position, and nothing is copied.
- **`serial.keep` sets how much output is retained.** The file retains at least that amount, and at
  most a quarter more. If `serial.keep` is unset, the log of a background VM retains 4 MiB, while a
  file named in the spec retains everything: whoever named the file decides how large it may become.
- **`kiln logs` skips the hole** and reports on standard error how many bytes are gone.
- **A file system without hole support is an error** at VM creation, rather than an unbounded log
  later.
- **A full file system drops output only while it is full.** The output then continues in the file,
  after a note about the number of dropped bytes. Any other error ends the output to the file.

**A FIFO** (`output = "fifo"`) is created if it does not exist. Kiln also opens it for reading, so
that it neither blocks waiting for a reader nor fails when a reader disconnects. Output that does not
fit in the FIFO is buffered in 256 KiB, as for an API client. When that buffer overflows, the oldest
output is dropped and replaced with a notice. A FIFO that Kiln created is not removed, just like a
file.

**Not done.** The planned `socket` value for `output` was not implemented: clients can already attach
to the console through the API ([decision 0033](0033-clients-of-a-console.md)).

**Known limit.** Programs that read the file from the beginning see zeroes in place of the hole.
`tail` does not.
