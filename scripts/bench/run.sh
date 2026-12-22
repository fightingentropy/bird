#!/usr/bin/env bash
#
# Measures bird against a local mock of X. No request leaves the machine and no real
# cookies, keychain items or caches are read.
#
#   scripts/bench/run.sh [--baseline PATH_TO_OLDER_BIRD] [--runs N] [--rtt MS] [scenario...]
#
# With --baseline the two binaries are interleaved and every metric is marked "real" or
# "within noise". Needs macOS, node and swiftc. See PERF.md for the scenarios.

set -euo pipefail

source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
RUNS=15
BASELINE=""
SCENARIOS=()

while (($#)); do
  case "$1" in
    --baseline) BASELINE="$(absolute "$2")"; shift 2 ;;
    --runs) RUNS="$2"; shift 2 ;;
    --rtt) RTT="$2"; shift 2 ;;
    -*) echo "unknown option $1" >&2; exit 2 ;;
    *) SCENARIOS+=("$1"); shift ;;
  esac
done
((${#SCENARIOS[@]})) || SCENARIOS=(version home home-expired home-cold read bookmarks query-ids)

if [[ ! -x "$WORK/pstat" || "$BENCH_DIR/pstat.swift" -nt "$WORK/pstat" ]]; then
  swiftc -O "$BENCH_DIR/pstat.swift" -o "$WORK/pstat"
fi
CURRENT="$(current_bird)"
prepare "$CURRENT" "$WORK/bird-current"
[[ -z "$BASELINE" ]] || prepare "$BASELINE" "$WORK/bird-baseline"
start_mock

for scenario in "${SCENARIOS[@]}"; do
  # Run in a shell before every measured command, with $cache set to that build's own
  # transaction id cache. bird keeps the ids for 30 minutes, so `home` alone measures a
  # command that follows another one, `home-expired` the first one after a break, and
  # `home-cold` the first one ever.
  before=""
  # `rejected` is a session X no longer accepts, so bird exits with an error.
  rejected=()
  control reset
  case "$scenario" in
    version) command=(--version) ;;
    home) command=(home -n 20) ;;
    home-expired) command=(home -n 20); before='sed -i "" -E "s/\"fetched_at_ms\":[0-9]+/\"fetched_at_ms\":0/" "$cache" 2>/dev/null' ;;
    home-cold) command=(home -n 20); before='rm -f "$cache"' ;;
    rejected) command=(home -n 20); rejected=(--allow-fail) ;;
    rejected-cold) command=(home -n 20); rejected=(--allow-fail); before='rm -f "$cache"' ;;
    home-json) command=(home -n 20 --json-full) ;;
    read) command=(read 1900000000000000001) ;;
    user-tweets) command=(user-tweets user_0 -n 20) ;;
    bookmarks) command=(bookmarks --all --max-pages 20 --json) ;;
    query-ids) command=(query-ids --fresh --json) ;;
    *) echo "unknown scenario $scenario" >&2; exit 2 ;;
  esac
  if ((${#rejected[@]})); then
    control "fail?path=verify_credentials&status=401"
    control "fail?path=HomeTimeline&status=401"
  fi
  wrap() {
    if [[ -n "$before" ]]; then
      printf '%s\0' /bin/sh -c "cache='$WORK/transaction-id-$1.json'; $before; BIRD_TRANSACTION_ID_CACHE=\"\$cache\" exec \"\$0\" \"\$@\"" "$WORK/bird-$1" "${command[@]}"
    else
      printf '%s\0' "$WORK/bird-$1" "${command[@]}"
    fi
  }
  current=(); while IFS= read -r -d '' word; do current+=("$word"); done < <(wrap current)
  echo "== $scenario: bird ${command[*]} (rtt ${RTT} ms)"
  if [[ -n "$BASELINE" ]]; then
    baseline=(); while IFS= read -r -d '' word; do baseline+=("$word"); done < <(wrap baseline)
    ./pstat run -n "$RUNS" -w 2 ${rejected[@]+"${rejected[@]}"} -- "${baseline[@]}" --vs "${current[@]}"
  else
    ./pstat run -n "$RUNS" -w 2 ${rejected[@]+"${rejected[@]}"} -- "${current[@]}"
  fi
done
