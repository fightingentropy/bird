#!/bin/bash
# Build and run an isolated source checkout containing no Cargo manifests,
# prior binaries or Rust source. Keep Blood's system-wide object cache.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd -P)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/bin" "$tmp/src/blood" "$tmp/src/crates/bird-core/src/query_ids"
for command in cargo rustc rustup rustdoc; do
    printf '#!/bin/sh\ntouch "%s/unexpected-rust"\nexit 73\n' "$tmp" >"$tmp/bin/$command"
    chmod 755 "$tmp/bin/$command"
done
export PATH="$tmp/bin:$PATH" BIRD_BLOOD_CACHE="$tmp/cache"
unset CARGO_MANIFEST_DIR CARGO_TARGET_DIR BIRD_DOMAIN_OUT
rsync -rt --exclude=dist --exclude=__pycache__ "$root/blood/" "$tmp/src/blood/"
mkdir "$tmp/src/scripts"
cp "$root"/{VERSION,LICENSE,NOTICE,README.md} "$tmp/src/"
cp "$root"/scripts/{package-release,install,test-release}.sh "$tmp/src/scripts/"
cp "$root/crates/bird-core/src/feature_profiles.json" "$tmp/src/crates/bird-core/src/"
cp "$root/crates/bird-core/src/query_ids/profiles.json" "$tmp/src/crates/bird-core/src/query_ids/"
cd "$tmp/src"
[[ -z $(find . \( -name Cargo.toml -o -name '*.rs' -o -name '*.a' -o -name '*.dylib' \) -print) ]]
case "$(uname -s):$(uname -m)" in
    Darwin:arm64)
        target=aarch64-apple-darwin
        bash blood/scripts/build.sh release
        bash blood/scripts/build.sh fixture
        python3 -IB blood/tests/launcher.py
        python3 -IB blood/scripts/install.py
        python3 -IB blood/scripts/audit.py blood/dist/bird
        ;;
    Linux:x86_64) target=x86_64-unknown-linux-gnu ;;
    *) echo "Expected Apple Silicon macOS or Linux x86_64." >&2; exit 1 ;;
esac
bash blood/scripts/build.sh service
bash blood/scripts/build.sh service-fixture
python3 -IB blood/tests/cache.py
python3 -IB blood/tests/service.py
bash blood/tests/provider.sh
python3 -IB blood/scripts/audit.py blood/dist/bird-service
export DIST_DIR="$tmp/releases"
TARGET_TRIPLE="$target" bash scripts/package-release.sh
bash scripts/test-release.sh
[[ ! -e "$tmp/unexpected-rust" ]]
