#!/usr/bin/env bash
# Measures the time from the start of `kiln run IMAGE` to the first output of its program, and to the
# end of the command.
#
#   lab/test-scripts/measure-image-start.sh IMAGE [RUNS]
#
# IMAGE is an image in the store with the program `echo`, and RUNS defaults to 100. The variable KILN
# selects the program `kiln`, and FLAGS contains more flags for `kiln run`. The first output is an upper
# bound for the first instruction of the program: it includes the start of `echo` in the guest and the
# transfer of its output. Five runs precede the measurement, so all files are in the page cache.
set -euo pipefail
# The decimal separator of the clock depends on the locale.
export LC_ALL=C

usage='usage: measure-image-start.sh IMAGE [RUNS]'
image=${1:?$usage}
runs=${2:-100}
kiln=${KILN:-kiln}
read -ra flags <<<"${FLAGS:-}"

# Prints the median, the 90th percentile and the maximum of the numbers in the input, which are
# microseconds, as milliseconds.
summary() {
  sort -n | awk -v title="$1" '{ times[NR] = $1 / 1000 }
    END { printf "%-14s median %.1f ms, p90 %.1f ms, maximum %.1f ms, %d runs\n",
      title, times[int((NR + 1) / 2)], times[int(NR * 0.9 + 0.5)], times[NR], NR }'
}

first=$(mktemp)
last=$(mktemp)
trap 'rm -f "$first" "$last"' EXIT
for ((run = -4; run <= runs; run++)); do
  start=${EPOCHREALTIME/./}
  exec {output}< <(exec "$kiln" run "${flags[@]}" --no-input "$image" echo started)
  read -r line <&"$output"
  printed=${EPOCHREALTIME/./}
  # The end of the output is that of the command.
  read -r <&"$output" || true
  end=${EPOCHREALTIME/./}
  exec {output}<&-
  [[ $line == started ]] || { echo "unexpected output: $line" >&2; exit 1; }
  ((run > 0)) || continue
  echo $((printed - start)) >>"$first"
  echo $((end - start)) >>"$last"
done
summary 'first output' <"$first"
summary 'end' <"$last"
