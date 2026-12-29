#!/usr/bin/env bash
# Runs a job on a lab host in a Kiln VM with another kernel, so that Kiln runs on this kernel.
#
#   run-vm.sh TIME_LIMIT_SECONDS DIRECTORY...
#
# The working directory is the lab directory. The DIRECTORIES in it contain the files of the job, and
# one of them is `programs` with `kiln`. The directory `nested-vm` contains the files of this run:
#
#   kernel, initramfs, disk.ext4  the image of the VM, from lab/test-vm
#   vm.toml                       the VM
#   share/                        what lab/test-vm/run-job-as-init.sh describes, without share/lab
#
# `cargo xtask test --kernel` creates this directory, and removes it after every run.
set -euo pipefail

time_limit=${1:?usage: run-vm.sh TIME_LIMIT_SECONDS DIRECTORY...}
shift

# After an interruption, the directory may already be removed. The script must not create it again.
cd nested-vm
mkdir -p share/lab share/results runtime
for directory in "$@"; do
  # Hard links take no space. The VM only reads these files.
  cp --archive --link "../$directory" share/lab/
done

processors=${KILN_TEST_PROCESSORS:?}
export XDG_RUNTIME_DIR=$PWD/runtime KILN_IMAGES=$PWD/images
# The standard input is this script.
timeout --kill-after=30 "$time_limit" taskset --cpu-list "$processors" \
  share/lab/programs/kiln run --file vm.toml \
  --set cpu.count="$(taskset --cpu-list "$processors" nproc)" </dev/null
