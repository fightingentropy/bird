#!/usr/bin/env bash
#
# Checks that two builds of bird print the same and exit the same, on success and when X
# answers with errors. Uses the same local mock as run.sh.
#
#   scripts/bench/same-output.sh PATH_TO_OLDER_BIRD

set -euo pipefail

source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
prepare "$(absolute "$1")" "$WORK/bird-baseline"
prepare "$(current_bird)" "$WORK/bird-current"
start_mock

control() { curl -fsS "http://127.0.0.1:$PORT/$1" >/dev/null; }

# Runs one build and records everything it shows. Only the time of a query id refresh differs
# between two runs.
capture() {
  local build="$1" code=0
  shift
  rm -f "$BIRD_TRANSACTION_ID_CACHE" "$BIRD_QUERY_IDS_CACHE"
  "./bird-$build" "$@" >"$build.out" 2>"$build.err" || code=$?
  echo "exit $code" >>"$build.err"
  sed -E -i '' -e 's/"(fetchedAt|ageMs)": .*/"\1": .../' "$build.out"
}

failed=0
# compare CONDITION ARGS...  where CONDITION is "ok" or a list like "graphql=500,settings=401"
compare() {
  local condition="$1" entry
  shift
  for build in baseline current; do
    control reset
    if [[ "$condition" != ok ]]; then
      for entry in ${condition//,/ }; do control "fail?path=${entry%=*}&status=${entry#*=}"; done
    fi
    capture "$build" "$@"
  done
  if cmp -s baseline.out current.out && cmp -s baseline.err current.err; then
    echo "same      [$condition] bird $* ($(wc -c <current.out | tr -d ' ') bytes, $(tail -1 current.err))"
  else
    echo "DIFFERENT [$condition] bird $*"
    diff baseline.out current.out | head -5 || true
    diff baseline.err current.err | head -5 || true
    failed=1
  fi
}

compare ok check
compare ok whoami
compare ok home -n 20
compare ok home -n 20 --json-full
compare ok home --following -n 20 --json
compare ok read 1900000000000000001
compare ok read 1900000000000000001 --json
compare ok replies 1900000000000000001
compare ok thread 1900000000000000001 --json
compare ok search "from:user_0" -n 20
compare ok mentions --user user_1
compare ok mentions --user "not a handle"
compare ok user-tweets user_0 -n 20
compare ok likes -n 20
compare ok bookmarks -n 20
compare ok bookmarks --all --max-pages 5 --json
compare ok bookmarks --all --max-pages 1 --thread-meta --json
compare ok lists
compare ok news
compare ok query-ids --fresh --json
compare ok home -n 0
for condition in verify_credentials=401 verify_credentials=403 verify_credentials=500 \
  verify_credentials=404,settings=401 verify_credentials=500,settings=500 \
  HomeTimeline=401 HomeTimeline=500 HomeTimeline=404 ondemand=404 \
  verify_credentials=401,HomeTimeline=401; do
  compare "$condition" home -n 20
done
compare verify_credentials=401 bookmarks -n 20
compare verify_credentials=401 mentions
compare verify_credentials=401 whoami
compare verify_credentials=401 query-ids --fresh --json
compare Bookmarks=404 bookmarks -n 20
export TWITTER_PROXY=http://127.0.0.1:1
compare ok home -n 20
exit $failed
