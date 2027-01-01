# 0315: Checksum of the snapshot description

**Context.** The first line of `state` [describes the snapshot](0048-the-snapshot-format.md): its ID,
its parent, the size of its memory and its disks. It contains the checksum of the second line, but
had none of its own. A restore reads only this line of the parents of a snapshot. A changed digit in
it could pass all other checks.

**Choice.** From format 4, the last field of the line is `description_crc32`, the CRC-32 of all bytes
before this field.

- **The line is verified alone.** The checksum does not include the second line, so the restore of a
  chain reads no more than before.
- **The checksum is a field of the JSON object,** not text after it. Kiln 1.0 parses the line before
  it compares the format number, and ignores unknown fields. It therefore still reports that the
  snapshot has a newer format.
- **The checksum covers bytes, not values.** A reader needs no canonical form of JSON, and verifies
  the line before it parses it.
- **Each line that ends with the field is verified,** whatever its format number, because this number
  can be damaged too. From format 4, a line without the field is damaged.
- **The formats 1 to 3 have no such checksum,** and remain readable.

**Evidence.** A test changes each bit of a line in format 4. All changes are refused, except for the
case of the hexadecimal digits of the checksum. Kiln 1.0.1 reads the same file in a unit test, and
reports: "the snapshot of Kiln 1.1.0 has format 4, but this version supports only formats up to 3".

**Rejected.**

- *One checksum for both lines.* A check of a parent would have to read its machine state.
- *A third line.* Kiln 1.0 and the readers of streams expect two.

**No checksum of the memory yet.** On an Apple M4, `crc32fast` processes 256 MiB in 9 to 15 ms (6
runs, other load on the host), and a write of the same data to the page cache takes 76 to 292 ms. On
x86-64, the speed was not measured separately. The computation is therefore cheap beside the copy, at
least on this processor. The verification is not: it reads the complete file, while a lazy restore
reads only the pages that the guest needs. Only an explicit command could verify the memory. The
checksum would be one optional field in the description for each `memory` file. The description can
get new fields in any minor release, so this field does not have to be part of format 4.

**Limits.**

- A CRC-32 detects corruption, not tampering.
- A program that edits the first line must compute the checksum again.
