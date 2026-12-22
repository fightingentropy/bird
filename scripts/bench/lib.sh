# Shared by run.sh and same-output.sh: a local mock of X and an environment in which bird
# talks to nothing else. Callers set PORT and RTT if they need to.
# shellcheck shell=bash

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BENCH_DIR="$ROOT_DIR/scripts/bench"
WORK="${BIRD_BENCH_WORK:-$ROOT_DIR/target/bench}"
PORT="${BIRD_BENCH_PORT:-41200}"
RTT=0
mkdir -p "$WORK/home"

absolute() { echo "$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"; }

# Prints the binary to test: $BIRD_BENCH_BIN, or a release build of this checkout.
current_bird() {
  if [[ -n "${BIRD_BENCH_BIN:-}" ]]; then
    absolute "$BIRD_BENCH_BIN"
  else
    (cd "$ROOT_DIR" && cargo build --locked --release -p bird-cli --bin bird) >&2
    echo "$ROOT_DIR/target/release/bird"
  fi
}

# bird only trusts /etc/ssl/cert.pem. Rather than touch the system or add a way to override
# that in the shipped binary, a copy is pointed at a bundle of the same path length that
# also holds the mock's CA. It is looked up relative to the working directory.
prepare() {
  [[ -f "$1" && -x "$1" ]] || { echo "not an executable: $1" >&2; exit 1; }
  perl -0pe 's{/etc/ssl/cert\.pem}{./bench-roots.pem}g' "$1" >"$2"
  chmod +x "$2"
  codesign --force --sign - "$2" 2>/dev/null
}

# Changes how the mock answers, see mock-x.mjs.
control() { curl -fsS "http://127.0.0.1:$PORT/$1" >/dev/null; }

# Starts the mock and moves into $WORK with an environment that keeps bird away from the
# real home folder, keychain and browsers: it never looks there when both cookies are set.
start_mock() {
  node "$BENCH_DIR/mock-x.mjs" --port "$PORT" --work "$WORK" --rtt "$RTT" >"$WORK/mock.log" 2>&1 &
  MOCK=$!
  trap 'kill $MOCK 2>/dev/null || true' EXIT
  until grep -q '^ready' "$WORK/mock.log" 2>/dev/null; do
    kill -0 $MOCK 2>/dev/null || { cat "$WORK/mock.log" >&2; exit 1; }
    sleep 0.1
  done

  cd "$WORK"
  export HOME="$WORK/home" TWITTER_PROXY="http://127.0.0.1:$PORT"
  export AUTH_TOKEN=bench-auth-token CT0=bench-csrf-token
  export BIRD_TRANSACTION_ID_CACHE="$WORK/transaction-id.json" BIRD_QUERY_IDS_CACHE="$WORK/query-ids.json"
  unset TWITTER_AUTH_TOKEN TWITTER_CT0 BIRD_CURL_IMPERSONATE BIRD_FEATURES_JSON BIRD_FEATURES_CACHE BIRD_FEATURES_PATH
}
