#!/usr/bin/env bash
# Runs each fuzz target in `<directory>/programs` for this number of seconds, three at a time. Each
# starts with the inputs in `<directory>/seeds`, if present. Inputs that reach new code are saved in
# `<directory>/corpus` for the next run, and failing inputs in `<directory>/failures`.
#
# The target `machine_state` is skipped if this user has no access to KVM. In GitHub Actions, a
# skipped target also becomes a warning of the job.
#
# KILN_TEST_PROCESSORS overrides the CPUs.
#
# usage: run-fuzzers.sh <directory> <seconds>
set -euo pipefail

cd "$1"
export SECONDS_EACH=$2
rm -rf failures logs
mkdir -p corpus failures logs seeds

# Reports a target that cannot run, with the reason.
report_skipped() {
  printf '%-10s SKIPPED %s\n' "$1" "$2"
  if [[ ${GITHUB_ACTIONS:-} == true ]]; then
    echo "::warning title=Fuzz target $1 skipped::$2"
  fi
}
export -f report_skipped

# Prints the number of inputs that a target has run. With several processes, libFuzzer prints no
# final statistics, but the progress of all processes in lines such as `#5835: cov: 9691`.
count_runs() {
  awk '/number_of_executed_units/ { count = $2 }
    /^#[0-9]+: cov/ { count = substr($1, 2, length($1) - 2) }
    END { print count }' "$1"
}
export -f count_runs

# Saves the states of all threads of a target every 3 s, until the target ends. libFuzzer only
# reports that an input has reached the time limit, and not the system call that does not return.
save_thread_states() {
  local program=$1 file=$2 thread
  while sleep 3 && [[ -d /proc/$program ]]; do
    for thread in "/proc/$program/task/"*; do
      # A thread can end at any time, and only root can read the stack.
      cat "$thread/comm" "$thread/wchan" "$thread/syscall" "$thread/stat" "$thread/stack" || true
      echo
    done >"$file.new" 2>/dev/null
    mv "$file.new" "$file"
  done
}
export -f save_thread_states

# Fuzzes one target. Its files are in memory, and are removed at the end. Only those of
# `direct_block` are in /var/tmp, because direct I/O requires a storage device.
run_one() {
  local name=$1 temporary options=() program watcher status=0
  temporary=$(mktemp -d /dev/shm/kiln-fuzz-XXXXXX)
  # The guest of `file_server` can remove the permissions of its directories.
  trap 'chmod -R u+rwX "$temporary"; rm -rf "$temporary"' RETURN
  mkdir -p "corpus/$name" "failures/$name" "seeds/$name"
  if [[ $name == machine_state ]]; then
    if [[ ! -r /dev/kvm || ! -w /dev/kvm ]]; then
      report_skipped "$name" "this user has no access to /dev/kvm"
      return
    fi
    # This target mostly waits for the kernel to release machines, so several processes run at once.
    options=(-max_len=64 -fork=4 -ignore_timeouts=0 -ignore_ooms=0)
  fi
  # libFuzzer starts with short inputs and increases their length slowly. A short run never reaches
  # the length of a sequence of several actions. In 15 s with a new corpus, long inputs from the
  # start reached 12 to 44 % more edges of `block`, `content_server`, `file_server` and `oci_image`.
  # They reached 8 and 10 % fewer edges of these two parsers.
  if [[ $name != migration && $name != snapshot ]]; then
    options+=(-len_control=0)
  fi
  TMPDIR=$temporary taskset --cpu-list "$CPUS" "programs/$name" \
    -max_total_time="$SECONDS_EACH" -timeout=10 -rss_limit_mb=1024 -print_final_stats=1 \
    -artifact_prefix="failures/$name/" "${options[@]}" \
    "corpus/$name" "seeds/$name" >"logs/$name.log" 2>&1 &
  program=$!
  save_thread_states "$program" "$temporary/threads" &
  watcher=$!
  wait "$program" || status=$?
  # This takes up to 3 s.
  wait "$watcher"
  if ((status == 0)); then
    printf '%-10s ok      %s runs, %s\n' "$name" \
      "$(count_runs "logs/$name.log")" \
      "$(grep -o 'cov: [0-9]*' "logs/$name.log" | tail -1)"
  else
    printf '%-10s FAILED\n%s\n' "$name" "$(grep -v '^#' "logs/$name.log" | tail -30)"
    if grep -q 'libFuzzer: timeout' "logs/$name.log"; then
      printf 'threads before the time limit:\n%s\n' "$(cat "$temporary/threads")"
    fi
    return 1
  fi
}
export -f run_one
# By default, CPU 0 is left to other programs.
export CPUS=${KILN_TEST_PROCESSORS:-1-$(($(nproc) - 1))}

# shellcheck disable=SC2016 # The inner shell expands the variable.
find programs -type f -printf '%f\0' | sort --zero-terminated |
  xargs --null --max-procs 3 --replace='{}' bash -c 'run_one "$1"' run_one '{}' || {
  echo "failed: the inputs are in $PWD/failures" >&2
  exit 1
}
