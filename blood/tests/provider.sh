#!/bin/bash
# Run without reading machine credentials, settings or query caches.
set -euo pipefail
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/.config/bird" "$tmp/Library/Caches/x"
printf '%s' '{"global":{"file_only":true,"operation":true},"sets":{"search":{"inherited":true}}}' > "$tmp/.config/bird/features.json"
printf '%s' '{"ids":{"HomeTimeline":"custom_X","Viewer":"/invalid"}}' > "$tmp/Library/Caches/x/query-ids.json"
printf '%s' '{"ids":{"HomeTimeline":"custom_Bird"}}' > "$tmp/.config/bird/query-ids-cache.json"
BIRD_DOMAIN_OUT="$tmp" bash scripts/build.sh provider
xcrun clang -std=c17 -Wall -Wextra -Werror -I"$tmp" tests/provider.c native/Provider.c \
    "$tmp/libbird_provider.a" -lcurl -framework Security -framework CoreFoundation -o "$tmp/test"
printf '%s' '{"authToken":"synthetic","ct0":"demo"}' | env -i HOME="$tmp" \
    AUTH_TOKEN=test CT0=demo BIRD_FEATURES_JSON='{"sets":{"homeTimeline":{"operation":false}}}' \
    /usr/bin/sandbox-exec -p '(version 1)(allow default)(deny network*)(deny file-write*)(deny process-fork)' "$tmp/test"
