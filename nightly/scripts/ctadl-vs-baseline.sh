#!/usr/bin/env bash
# Stands in for `ctadl` so that every `ctadl query` a run makes is also answered by a baseline
# build, on the same index, and the two reports are compared with `ctadl diff-query`.
#
#   CTADL_NEW_BIN       the build under test; every command runs it, and its output and exit
#                       status are what the caller sees.
#   CTADL_BASELINE_BIN  the build to compare with. It runs only `query` and `diff-query`.
#   CTADL_VS_BASELINE_LOG  optional; a file each disagreement appends one line to. A caller that
#                       expects a query to fail cannot tell a disagreement from that failure by
#                       the exit status alone, so a run checks that this file stays empty.
#
# For `query`, the new build runs with the arguments given. Then the baseline runs with the same
# arguments and environment, its `-o`/`--output` and `--dump-taint-graph` paths suffixed with
# `.baseline` and its stdout and stderr sent to `<output>.baseline.log`. Then the baseline's
# `diff-query <output>.baseline <output>` writes its report to `<output>.diff-query`. The script
# exits with the new build's status if both builds exited alike and the report's first line is
# `IDENTICAL`; otherwise it names both files on stderr and exits non-zero. A query whose
# arguments name no output file is a disagreement too: there is nothing to compare.
#
# Usage, with the nightly suite:
#   CTADL_NEW_BIN=... CTADL_BASELINE_BIN=... CTADL_BIN=nightly/scripts/ctadl-vs-baseline.sh \
#     cargo xtask regression
set -uo pipefail

new=${CTADL_NEW_BIN:?CTADL_NEW_BIN must name the ctadl build under test}
base=${CTADL_BASELINE_BIN:?CTADL_BASELINE_BIN must name the baseline ctadl build}

if [[ ${1-} != query ]]; then
  exec "$new" "$@"
fi

disagree() {
  echo "ctadl-vs-baseline: $*" >&2
  if [[ -n ${CTADL_VS_BASELINE_LOG-} ]]; then
    printf '%s\n' "$*" >>"$CTADL_VS_BASELINE_LOG"
  fi
}

# The baseline's arguments are the caller's with every output path suffixed. `store` is passed on
# to `diff-query`, which reads the same store.
out=
store=()
base_args=()
positional=false
for ((i = 1; i <= $#; i++)); do
  arg=${!i}
  if $positional; then
    base_args+=("$arg")
    continue
  fi
  case $arg in
    --)
      positional=true
      base_args+=("$arg")
      ;;
    -o | --output | --dump-taint-graph | -m | --models | --store)
      j=$((i + 1))
      value=${!j-}
      if ((j > $#)); then
        disagree "\`ctadl $*\`: $arg takes a value"
        exec "$new" "$@"
      fi
      i=$j
      case $arg in
        -o | --output)
          out=$value
          base_args+=("$arg" "$value.baseline")
          ;;
        --dump-taint-graph) base_args+=("$arg" "$value.baseline") ;;
        --store)
          store=(--store "$value")
          base_args+=("$arg" "$value")
          ;;
        *) base_args+=("$arg" "$value") ;;
      esac
      ;;
    --output=*)
      out=${arg#--output=}
      base_args+=("$arg.baseline")
      ;;
    -o?*)
      out=${arg#-o}
      base_args+=("$arg.baseline")
      ;;
    --dump-taint-graph=*) base_args+=("$arg.baseline") ;;
    --store=*)
      store=(--store "${arg#--store=}")
      base_args+=("$arg")
      ;;
    *) base_args+=("$arg") ;;
  esac
done

"$new" "$@"
new_status=$?

if [[ -z $out ]]; then
  disagree "\`ctadl $*\` (in $PWD) names no output file, so there is nothing to compare"
  exit $((new_status == 0 ? 1 : new_status))
fi

"$base" "${base_args[@]}" >"$out.baseline.log" 2>&1
base_status=$?

why=
if ((new_status != base_status)); then
  why="the new build exited $new_status and the baseline $base_status (see $out.baseline.log)"
elif [[ ! -f $out ]]; then
  why="the new build wrote no $out"
elif [[ ! -f $out.baseline ]]; then
  why="the baseline wrote no $out.baseline (see $out.baseline.log)"
else
  "$base" diff-query ${store[@]+"${store[@]}"} "$out.baseline" "$out" >"$out.diff-query" 2>&1
  diff_status=$?
  if [[ $(head -n 1 "$out.diff-query") != IDENTICAL ]]; then
    why="diff-query exited $diff_status; see $out.diff-query"
  fi
fi

if [[ -n $why ]]; then
  disagree "$PWD: $out.baseline (baseline) and $out (new) differ: $why"
  exit $((new_status == 0 ? 1 : new_status))
fi
exit "$new_status"
