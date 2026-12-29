#!/usr/bin/env bash
# Runs every test binary that `cargo xtask test` copied to this machine, three at a time, and saves
# their logs. All arguments are passed to each binary.
#
# The file test-logs/failed-programs contains the names of the logs of all failed binaries, one per
# line.
#
# KILN_LAB_DIRECTORY overrides the directory of the binaries. KILN_TEST_PROCESSORS overrides the
# CPUs for the tests, which by default exclude CPU 0 for the services of the host. KILN_TEST_SECONDS
# overrides the time limit of 240 s per binary. Test programs of the Go SDK end with .test, those of
# the Python SDK with .pyz, and those of the TypeScript SDK with .mjs. They use the first argument
# as a filter for test names.
#
# If KILN_TEST_COVERAGE is set, programs that were compiled with `-Cinstrument-coverage` write their
# counters to the directory coverage-profiles.
#
# During the tests, the kernel may allocate up to 2 GiB of huge pages for programs that reserve them.
# It frees each page after its use.
set -euo pipefail

cd "${KILN_LAB_DIRECTORY:-/var/lib/kiln-lab}"
export KILN_TEST_PROCESSORS=${KILN_TEST_PROCESSORS:-1-3}
export KILN_TEST_SECONDS=${KILN_TEST_SECONDS:-240}
rm -rf test-logs coverage-profiles
mkdir test-logs
export KILN_LAB_DIRECTORY=$PWD

if [[ -n ${KILN_TEST_COVERAGE:-} ]]; then
  # The processes of a program share one file (%m), also those of other users. They map their
  # counters from it (%c), so killed processes and processes in a jail lose none.
  umask 000
  mkdir coverage-profiles
  export LLVM_PROFILE_FILE=$PWD/coverage-profiles/%m%c.profraw
fi

huge_pages=/proc/sys/vm/nr_overcommit_hugepages
previous_huge_pages=$(<"$huge_pages")
trap 'echo "$previous_huge_pages" >"$huge_pages"' EXIT
echo 1024 >"$huge_pages"

# Prints the numbers of the processes with this runtime directory in their environment: a test binary
# and all processes that it has started.
processes_of() {
  grep --files-with-matches --null-data --line-regexp --fixed-strings "XDG_RUNTIME_DIR=$1" \
    /proc/[0-9]*/environ 2>/dev/null | cut --delimiter=/ --fields=3 | grep --invert-match "^$BASHPID$"
}

# Prints the name, the state and the kernel stack of each thread of these processes, which shows
# where a test hangs.
print_threads() {
  local process thread
  for process in "$@"; do
    # The list includes subshells of this script that have already ended.
    [[ -d /proc/$process ]] || continue
    echo "process $process of $(awk '/^PPid/ { print $2 }' "/proc/$process/status")"
    for thread in "/proc/$process/task/"*; do
      echo "  $(<"$thread/comm") ($(awk '/^State/ { print $2 }' "$thread/status"))," \
        "system call $(cut --delimiter=' ' --fields=1-3 "$thread/syscall"):" \
        "$(awk '{ print $2 }' "$thread/stack" | head --lines=4 | xargs)"
    done
  done 2>/dev/null || true
}

# Kills the processes that a test binary has left behind, and removes its directories. A failed test
# may not stop its VMs, and killed VMs and tests leave files behind.
clean_up() {
  local processes
  mapfile -t processes < <(processes_of "$runtime")
  # The list includes the commands that created it, which have already ended.
  kill -KILL "${processes[@]}" 2>/dev/null || true
  rm -rf --one-file-system "$runtime" "$TMPDIR"
}

# Runs a command and returns its exit code, or 124 if it exceeds the time limit. In that case, it
# prints the threads first and then kills all processes of the runtime directory.
run_with_limit() {
  local process timer result=0 processes
  "$@" &
  process=$!
  sleep "$KILN_TEST_SECONDS" &
  timer=$!
  wait -n "$process" "$timer" || result=$?
  if kill "$timer" 2>/dev/null; then
    return "$result"
  fi
  mapfile -t processes < <(processes_of "$XDG_RUNTIME_DIR")
  echo "not finished after $KILN_TEST_SECONDS s:"
  print_threads "${processes[@]}"
  kill -KILL "$process" "${processes[@]}" 2>/dev/null || true
  return 124
}

# Prints the reason why a test binary has failed, and records its name.
report_failure() {
  local name=$1 reason=$2
  echo "$name" >>test-logs/failed-programs
  printf '%-20s FAILED\n%s\n' "$name" "$reason"
}

# Runs one binary with its own runtime directory and its own directory for temporary files. Its output
# is printed at once, and not mixed with that of others. The binary fails if its tests succeed, but
# leave temporary files.
run_one() {
  local binary=$1 name log result left
  shift
  name=$(basename "$binary")
  if [[ $name == *.test ]]; then
    name=${name%.test}
    set -- -test.v -test.run "${1:-.}"
  elif [[ $name == *.pyz ]]; then
    name=${name%.pyz}
    set -- "${1:-}"
  elif [[ $name == *.mjs ]]; then
    name=${name%.mjs}
    set -- --test-reporter=tap --test-name-pattern="${1:-.}" "$binary"
    binary=programs/node
  else
    # The name ends with a hash from Cargo.
    name=${name%-*}
    set -- --include-ignored "$@"
  fi
  log=test-logs/$name.log
  runtime=$(mktemp -d /tmp/kiln-tests-XXXXXX)
  TMPDIR=$(mktemp -d /tmp/kiln-files-XXXXXX)
  # Tests start processes of other users.
  chmod 755 "$TMPDIR"
  # These are not local variables, because the trap runs after the end of this function.
  trap clean_up EXIT
  # A killed background VM leaves its record in the image store.
  export XDG_RUNTIME_DIR=$runtime KILN_IMAGES=$runtime/images TMPDIR
  # Bash makes background commands ignore SIGINT and SIGQUIT, and Kiln would then ignore them too.
  if run_with_limit env --default-signal=INT,QUIT \
    taskset --cpu-list "$KILN_TEST_PROCESSORS" "$binary" "$@" >"$log" 2>&1; then
    left=$(find "$TMPDIR" -mindepth 1 -maxdepth 1 -printf '%f ')
    if [[ -n $left ]]; then
      report_failure "$name" "the tests left temporary files: $left"
      return 1
    fi
    result=$(sed -n 's/^# pass \([0-9]*\)$/test result: ok. \1 passed/p; /^test result/p' "$log" | tail -1)
    # Go does not report the number of tests.
    printf '%-20s %s\n' "$name" \
      "${result:-test result: ok. $(grep --count '^--- PASS' "$log") passed}"
  else
    report_failure "$name" "$(cat "$log")"
    return 1
  fi
}
export -f processes_of print_threads clean_up run_with_limit report_failure run_one

printf '%s\0' tests/* |
  xargs --null --max-procs 3 --replace='{}' bash -c 'run_one "$@"' run_one '{}' "$@" || {
  echo "failed: see above" >&2
  exit 1
}
