#!/usr/bin/env bash
# Moves a running guest between hosts whose processors differ.
#
#   move-guest.sh save RELEASE PROFILES GUEST
#   move-guest.sh restore RELEASE GUEST
#
# `save` combines the profile of this host with those of its vendor in PROFILES/*/profile.json, as
# printed by `kiln cpu profile`. It starts a guest with the result, and writes a snapshot of it to
# the archive GUEST.
#
# `restore` restores this snapshot on another host. If the host meets the profile, the guest must
# continue without errors and with correct clocks. Otherwise Kiln must refuse the restore.
#
# RELEASE is the directory with the files of a release. A summary goes to standard output.
set -euo pipefail

usage() {
  sed -n 's/^#   /usage: /p' "$0" >&2
  exit 2
}

# The snapshot contains the path of the disk image, so the directory is the same on each host.
work=/tmp/kiln-moved-guest

# Runs without end, with the vector and hash instructions that Python's libraries choose at start.
work_of_guest='
import hashlib, os, zlib

data = os.urandom(1 << 20)
results = lambda: (hashlib.sha256(data).digest(), hashlib.md5(data).digest(), zlib.crc32(data))
expected = results()
rounds = 0
while results() == expected:
    rounds += 1
    with open("/run/rounds.new", "w") as file:
        file.write(str(rounds))
    os.rename("/run/rounds.new", "/run/rounds")
open("/run/wrong", "w").close()
'

fail() {
  echo "error: $*" >&2
  kiln logs moved 2>/dev/null | tail -n 40 >&2 || true
  exit 1
}

# Unpacks the release, and removes the VM and the files at the end.
prepare() {
  mkdir -m 700 "$work" "$work/run"
  trap 'kiln rm --force moved >/dev/null 2>&1 || true; rm -rf "$work"' EXIT
  cd "$work"
  tar -xzf "$1/kiln-x86_64.tar.gz"
  tar -xzf "$1/kiln-guest-x86_64.tar.gz"
  export XDG_RUNTIME_DIR=$work/run PATH=$work/kiln:$PATH
}

# Prints the name of the processor.
processor() {
  sed -n 's/^model name.*: //p' /proc/cpuinfo | head -n 1
}

in_guest() {
  timeout 20 kiln exec moved -- "$@" </dev/null
}

save() {
  local vendor profiles=(own.json) profile
  kiln cpu profile >own.json
  vendor=$(grep '"vendor"' own.json)
  for profile in "$1"/*/profile.json; do
    if grep --quiet --fixed-strings "$vendor" "$profile"; then
      profiles+=("$profile")
    fi
  done
  kiln cpu common "${profiles[@]}" >fleet.json
  kiln run --detach --name moved --cpu-profile fleet.json --kernel guest/vmlinux --memory 256MiB \
    --vsock cid=3 --disk path=guest/rootfs.ext4,overlay=moved.overlay >/dev/null
  timeout 20 kiln exec moved -- sh -c 'cat >/run/work.py' <<<"$work_of_guest"
  in_guest sh -c 'setsid python3 /run/work.py >/run/output 2>&1 &'
  sleep 2
  [[ $(in_guest cat /run/rounds) -gt 0 ]] || fail "the guest does not work"
  processor >origin
  kiln snapshot create --with-disks moved snapshot >/dev/null
  tar --create --sparse --zstd --file "$2" snapshot fleet.json origin
  echo "Saved a guest on $(processor), with the profile of ${#profiles[@]} hosts"
}

# Checks that the program in the guest continues, and that the clocks of the guest are right.
check_guest() {
  local rounds uptime started elapsed difference
  rounds=$(in_guest cat /run/rounds)
  uptime=$(in_guest cut -d ' ' -f 1 /proc/uptime)
  started=$(date +%s.%N)
  sleep 5
  elapsed=$(in_guest cut -d ' ' -f 1 /proc/uptime | awk -v before="$uptime" '{ print $1 - before }')
  started=$(date +%s.%N | awk -v before="$started" '{ print $1 - before }')
  # A wrong frequency of the time stamp counter would show here.
  awk -v guest="$elapsed" -v host="$started" 'BEGIN { exit !(guest > host - 0.5 && guest < host + 0.5) }' ||
    fail "$elapsed s passed in the guest, and $started s on the host"
  difference=$(($(in_guest date +%s) - $(date +%s)))
  ((difference >= -2 && difference <= 2)) || fail "the clock of the guest is $difference s off"
  in_guest test ! -e /run/wrong || fail "the guest computed a wrong result"
  [[ $(in_guest cat /run/rounds) -gt $rounds ]] || fail "the program in the guest has stopped"
  if in_guest dmesg | grep --extended-regexp 'BUG|Oops|unchecked MSR|general protection|Call Trace'; then
    fail "the kernel of the guest reported an error"
  fi
}

restore() {
  local from here refusal=
  tar --extract --zstd --file "$1"
  from=$(<origin)
  here=$(processor)
  if ! kiln cpu check fleet.json >check.log 2>&1; then
    refusal=$(grep --max-count=1 '^error' check.log)
  fi
  if kiln snapshot restore snapshot >restore.log 2>&1; then
    [[ -z $refusal ]] || fail "restored, although the host does not meet the profile: $refusal"
    check_guest
    echo "Restored on $here, from $from"
  elif ! grep --quiet 'KILN-E0501\|KILN-E0417' restore.log; then
    fail "$(<restore.log)"
  elif [[ -n $refusal ]] || grep --quiet 'time stamp counter' restore.log; then
    echo "Refused on $here, from $from: $(grep --max-count=1 '^error' restore.log)"
  else
    fail "refused, although the host meets the profile: $(<restore.log)"
  fi
}

(($# >= 3)) || usage
action=$1
release=$(realpath "$2")
case $action in
  save)
    (($# == 4)) || usage
    others=$(realpath "$3") guest=$(realpath "$4")
    prepare "$release"
    save "$others" "$guest"
    ;;
  restore)
    guest=$(realpath "$3")
    prepare "$release"
    restore "$guest"
    ;;
  *) usage ;;
esac
