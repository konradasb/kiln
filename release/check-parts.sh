#!/usr/bin/env bash
# Checks the inputs of pack.sh: each file exists, and the programs and kernels have the format and
# the architecture of their directory. The tests of a release run on x86-64 only, so they cannot
# find an aarch64 archive with a program of another architecture.
#
#   ./check-parts.sh PARTS
set -euo pipefail

parts=${1:?usage: check-parts.sh PARTS}

# Prints the bytes of a file at an offset in hexadecimal: bytes FILE OFFSET COUNT
bytes() {
  od -A n -t x1 -j "$2" -N "$3" "$1" | tr -d ' \n'
}

# Checks the bytes of a part at an offset: expect PART OFFSET BYTES FORMAT
expect() {
  local found
  found=$(bytes "$parts/$1" "$2" $((${#3} / 2)))
  if [[ $found != "$3" ]]; then
    echo "$1 is not $4" >&2
    exit 1
  fi
}

# Checks the header of an ELF file, whose architecture is at offset 18.
expect_elf() {
  expect "$1" 0 7f454c46 'an ELF file'
  expect "$1" 18 "$2" "a file for $3"
}

files=(LICENSE NOTICE)
for architecture in x86_64 aarch64; do
  [[ -d $parts/$architecture ]] || continue
  files+=("$architecture/"{kiln,kiln-agent,vmlinux,config})
done
[[ ! -d $parts/macos-aarch64 ]] || files+=(macos-aarch64/kiln aarch64/{kiln-agent,vmlinux,config})
for file in "${files[@]}"; do
  if [[ ! -s $parts/$file ]]; then
    echo "$file is missing or empty" >&2
    exit 1
  fi
done

if [[ -d $parts/x86_64 ]]; then
  for file in kiln kiln-agent vmlinux; do
    expect_elf "x86_64/$file" 3e00 x86-64
  done
fi
if [[ -d $parts/aarch64 ]]; then
  expect_elf aarch64/kiln b700 aarch64
  expect_elf aarch64/kiln-agent b700 aarch64
  # The uncompressed kernel image of aarch64 has its magic number, `ARM\x64`, at offset 56.
  expect aarch64/vmlinux 56 41524d64 'a kernel image for aarch64'
fi
if [[ -d $parts/macos-aarch64 ]]; then
  expect macos-aarch64/kiln 0 cffaedfe0c000001 'a program for macOS on aarch64'
fi
