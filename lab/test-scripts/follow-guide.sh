#!/usr/bin/env bash
# Runs the commands of a guide, word for word, and compares their output with that in the guide.
#
#   follow-guide.sh GUIDE [RELEASE]
#
# Each section (`##`) with `bash` blocks runs in a new directory. The lines of its `text` blocks must
# be in the output, in this order. The section "Preparation" runs before each of the others. Blocks
# in other languages, such as `sh`, are not run.
#
# RELEASE is a directory with the files of an unpublished release, which replace those that the
# guide downloads. A guide that downloads nothing finds them unpacked. The programs in the directory
# `vmms`, if it exists, can be used too.
#
# If this script runs as root, each section has a network namespace of its own, without a connection
# to other hosts, and `ssh` runs its command on this host, with other VMs and in another directory.
set -euo pipefail

guide=$(realpath "${1:?usage: follow-guide.sh GUIDE [RELEASE]}")
release=${2:+$(realpath "$2")}
vmms=$(realpath vmms)
published=https://github.com/konradasb/kiln/releases/latest/download
# The README promises a start in less than five minutes.
limit=300

# Prints the content of the blocks in a language, in one section.
blocks() {
  awk -v section="## $1" -v fence="\`\`\`$2" '
    /^```/ { is_code = is_code ? 0 : ($0 == fence && is_here) + 1; next }
    is_code == 0 && /^## / { is_here = $0 == section }
    is_code == 2' "$guide"
}

# Fails unless all lines of the first file are in the second, in the same order.
contains() {
  awk 'FILENAME == ARGV[1] { expected[++count] = $0; next }
    $0 == expected[found + 1] { found++ }
    END {
      if (found == count) exit
      print "missing in the output: " expected[found + 1] >"/dev/stderr"
      exit 1
    }' "$1" "$2"
}

# Creates the directory and the environment that a section runs in.
prepare() {
  # The path of a socket cannot be long.
  work=$(mktemp -d "${TMPDIR:-/tmp}/kiln-guide-XXXXXX")
  export XDG_RUNTIME_DIR=$work/run
  mkdir -m 700 "$work"/{run,other,other/run}
  mkdir "$work"/{bin,here}
  trap remove EXIT
  cd "$work/here"
  if [[ -n $release ]] && ! grep -qF "$published" "$guide"; then
    tar -xzf "$release/kiln-$(uname -m).tar.gz"
    tar -xzf "$release/kiln-guest-$(uname -m).tar.gz"
    export PATH=$PWD/kiln:$PATH:$vmms
  fi
  if ((EUID == 0)); then
    ip link set lo up
    ip link add uplink type dummy
    ip address add 192.0.2.1/24 dev uplink
    ip link set uplink up
    ip route add default via 192.0.2.254
    printf '#!/bin/bash\ncd %q && XDG_RUNTIME_DIR=$PWD/run exec bash -c "${*:2}"\n' \
      "$work/other" >"$work/bin/ssh"
    chmod +x "$work/bin/ssh"
    export PATH=$work/bin:$PATH
  fi
}

# Removes the VMs and the files of a section. Processes that remain in its directory are killed.
remove() {
  local directory process
  if [[ -x $work/here/kiln/kiln ]]; then
    for directory in "$work"/{run,other/run}; do
      XDG_RUNTIME_DIR=$directory "$work/here/kiln/kiln" ps | awk 'NR > 1 { print $1 }' |
        XDG_RUNTIME_DIR=$directory xargs --no-run-if-empty "$work/here/kiln/kiln" rm --force \
          >/dev/null || true
    done
  fi
  cd /
  for process in /proc/[0-9]*; do
    if [[ $(readlink "$process/cwd") == "$work"/* ]]; then
      kill "${process#/proc/}" || true
    fi
  done
  rm -rf "$work"
}

# Runs one section, and prints its output if it fails.
follow() {
  local section=$1 start=$SECONDS
  prepare
  { blocks Preparation bash && blocks "$section" bash; } >commands
  blocks "$section" text >expected
  if [[ -n $release ]]; then
    sed -i "s|$published|file://$release|" commands
  fi
  # `kiln exec` would send the rest of this script to the guest if it came from standard input.
  if timeout "$limit" bash -euxo pipefail commands </dev/null >output 2>&1 &&
    contains expected output; then
    echo "ok: $section, $((SECONDS - start)) s"
  else
    cat output
    echo "FAILED: $section"
    return 1
  fi
}

export -f blocks contains prepare remove follow
export guide release vmms published limit
isolated=()
if ((EUID == 0)); then
  isolated=(unshare --net)
fi

failed=0
count=0
while read -r section; do
  if [[ $section != Preparation && -n $(blocks "$section" bash) ]]; then
    count=$((count + 1))
    "${isolated[@]}" bash -euo pipefail -c 'follow "$1"' follow "$section" || failed=1
  fi
done < <(sed -n 's/^## //p' "$guide")
if ((count == 0)); then
  echo "FAILED: no section of $guide has bash blocks"
  exit 1
fi
exit "$failed"
