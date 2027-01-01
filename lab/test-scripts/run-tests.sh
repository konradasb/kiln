#!/usr/bin/env bash
# Runs every test binary that `cargo xtask test` copied to this machine, three at a time, and saves
# their logs. All arguments are passed to each binary.
#
# The file test-logs/failed-programs contains the names of the logs of all failed binaries, one per
# line. These include binaries that were not run, or whose script was killed. A run without any test,
# for example because of a wrong filter, fails too.
#
# A test skips itself if the machine lacks something, such as a program or a PCI device, and is then
# counted as successful. The script prints these tests at the end, and lists them in
# test-logs/skipped-tests.
#
# KILN_LAB_DIRECTORY overrides the directory of the binaries. KILN_TEST_PROCESSORS overrides the
# CPUs for the tests, which by default exclude CPU 0 for the services of the host. KILN_TEST_SECONDS
# overrides the time limit of 480 s per binary. Test programs of the Go SDK end with .test, those of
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
export KILN_TEST_SECONDS=${KILN_TEST_SECONDS:-480}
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

# Prints the name of a test binary without the hash from Cargo, unless two crates have a binary with
# this name.
name_of() {
  local name=${1##*/} same
  case $name in
  *.test | *.pyz | *.mjs) echo "${name%.*}" ;;
  *)
    same=(tests/"${name%-*}"-*)
    if ((${#same[@]} == 1)); then
      name=${name%-*}
    fi
    echo "$name"
    ;;
  esac
}

# Prints the reason why a test binary has failed, and records its name.
report_failure() {
  local name=$1 reason=$2
  echo "$name" >>test-logs/failed-programs
  printf '%-20s FAILED\n%s\n' "$name" "$reason"
}

# Adds each test that has skipped itself to test-logs/skipped-tests, with its reason. Removes the
# output of all successful Rust tests from the log, which has no other use.
record_skipped_tests() {
  local name=$1 log=$2
  # Rust prints the line `successes:` before the output, and again before the list of names.
  awk -v program="$name" -v skipped=test-logs/skipped-tests '
    NR == FNR {
      if ($0 == "successes:") { if (!first) first = FNR; last = FNR }
      next
    }
    first && FNR >= first && FNR <= last {
      if (/^---- .* stdout ----$/) test = $2
      if (/^skipped/) print program ", " test ": " $0 >>skipped
      next
    }
    # The names, and the empty lines around them.
    last && FNR > last && /^(    .*)?$/ { next }
    FNR > last { last = 0 }
    { print }
    # Go prints the reason in the line before.
    /^--- SKIP/ { print program ", " $3 ": " previous >>skipped }
    /^ok .* # SKIP|\.\.\. skipped / { print program ", " $0 >>skipped }
    { previous = $0; sub(/^ +/, "", previous) }
  ' "$log" "$log" >"$log.part" && mv "$log.part" "$log"
}

# Runs one binary with its own runtime directory and its own directory for temporary files. Its output
# is printed at once, and not mixed with that of others. The binary fails if its tests succeed, but
# leave temporary files.
run_one() {
  local binary=$1 name log result left
  shift
  name=$(name_of "$binary")
  if [[ $binary == *.test ]]; then
    set -- -test.v -test.run "${1:-.}"
  elif [[ $binary == *.pyz ]]; then
    set -- "${1:-}"
  elif [[ $binary == *.mjs ]]; then
    set -- --test-reporter=tap --test-name-pattern="${1:-.}" "$binary"
    binary=programs/node
  else
    set -- --include-ignored --show-output "$@"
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
  result=0
  # Bash makes background commands ignore SIGINT and SIGQUIT, and Kiln would then ignore them too.
  run_with_limit env --default-signal=INT,QUIT \
    taskset --cpu-list "$KILN_TEST_PROCESSORS" "$binary" "$@" >"$log" 2>&1 || result=$?
  record_skipped_tests "$name" "$log"
  if ((result == 0)); then
    echo "$name" >>test-logs/finished-programs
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
    echo "$name" >>test-logs/finished-programs
    report_failure "$name" "$(cat "$log")"
    return 1
  fi
}
export -f name_of processes_of print_threads clean_up run_with_limit report_failure \
  record_skipped_tests run_one

# Records the binaries without a result as failed. xargs starts no further ones after a signal has
# killed the script of one.
report_unfinished() {
  local binary name
  touch test-logs/finished-programs
  for binary in tests/*; do
    name=$(name_of "$binary")
    if ! grep --quiet --line-regexp --fixed-strings "$name" test-logs/finished-programs; then
      report_failure "$name" "the program was not run, or its script was killed"
    fi
  done
}

# Prints the tests that have skipped themselves.
print_skipped_tests() {
  if [[ -s test-logs/skipped-tests ]]; then
    echo "skipped tests:"
    sort test-logs/skipped-tests | sed 's/^/  /'
  fi
}

printf '%s\0' tests/* |
  xargs --null --max-procs 3 --replace='{}' bash -c 'run_one "$@"' run_one '{}' "$@" || {
  report_unfinished
  print_skipped_tests
  echo "failed: see above" >&2
  exit 1
}
print_skipped_tests

# The lines are those of Rust and Python, of Go, and of TypeScript.
if ! grep --quiet --extended-regexp '^(test result: .* [1-9][0-9]* passed|--- PASS|# pass [1-9])' \
  test-logs/*.log; then
  echo "failed: no test was run; does the filter match a test?" >&2
  exit 1
fi
