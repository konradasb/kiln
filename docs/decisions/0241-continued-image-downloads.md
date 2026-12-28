# 0241: Continued image downloads

**Context.** The download of a layer continues after a broken connection
([0200](0200-oci-images.md)), but only while the command runs. The layers were in files without a
name, so Ctrl-C, the end of an SSH session or a longer loss of the network discarded them. An image
with several gigabytes then had to be downloaded from its start.

**Choice.** The files of the layers stay in the image store after an interruption, and the next
command that needs a layer continues its file.

- **The name of a file is the digest of its layer**, `layer-sha256-DIGEST`. The layer can thus
  also belong to another image or come from another registry. The size of the file is the position at
  which the download continues, so a killed command leaves a usable file without any further action.
- **The content of a file is untrusted.** The process of the download reads it from the start for the
  digest, and then requests the rest. If the digest of the whole layer is wrong, the file may be the
  cause, and the layer is downloaded once more. If the digest is wrong again, the registry is the
  cause, and the pull fails. A complete file needs no request.
- **The conversion verifies each layer again** while it reads the layer, as before. A file that
  changes after the download therefore cannot become part of an image.
- **One command uses a file at a time**, and holds a lock on the file. The confined process inherits
  the lock, so the file of a killed command is free only after the end of this process. Another
  command that needs the same layer, for a different image, downloads it to a file without a name.
  Commands for the same image already wait for each other.
- **Only an interruption keeps the files:** a signal, a lost connection, or a refusal of the registry
  such as a rate limit. After wrong content, a full disk or a failed conversion, Kiln removes them. It
  also removes them as soon as the image is complete.
- **The files have two limits:** 24 hours after the last write, and 8 GiB together. The oldest files
  are removed first. Files in use do not count. Kiln has no service that could remove files at a
  certain time, so each command that adds or removes an image applies the limits. If the free storage
  is not sufficient for a download, Kiln removes all files that no command uses.

**Consequences.**

- An interrupted pull occupies storage until a later command removes the files. The user can delete
  them at any time.
- The process with the network reads the files that it receives. It could already write to them, and
  its system call filter is unchanged.
- An earlier version of Kiln ignores the files, and does not remove them.

**Rejected.**

- *A stored state of the digest,* which would save reading the file again. The state would need the
  same trust as the file, and a change of either would remain unnoticed until the end of the
  download.
- *A wait for the other command that downloads the same layer.* The other command can be slower, or
  wait for its own registry, and its failure would need another case.
- *A cache of complete layers.* It would save downloads for images with a common base, but occupy the
  storage of each layer a second time.
- *An option for the limits.* `KILN_IMAGES` already selects the disk for the files.

**Tests.** `crates/kiln/tests/container_images/pulls.rs` interrupts a pull with SIGTERM and with
SIGKILL, and compares the requests of the next pull. Another test changes the files in between, and
compares the disk with that of an undisturbed one. Tests of `kiln-registry` continue files that are
damaged, complete or too large. Tests of `kiln-image-store` verify the locks and the limits.
