#!/bin/bash
# Exercise the same SDK setup script as the runner, without any real downloads.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd -P)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export RUNNER_TEMP="$tmp" GITHUB_PATH="$tmp/path" GITHUB_ENV="$tmp/env" PATH="$tmp/tools:$PATH"
mkdir -p "$tmp/tools" "$tmp/source/src/std" "$tmp/source/std-store"
cat > "$tmp/tools/curl" <<'SH'
#!/bin/sh
set -eu
while [ "$1" != --output ]; do shift; done
cp "$RUNNER_TEMP/archive" "$2"
SH
chmod +x "$tmp/tools/curl"
reject() {
    if bash "$root/scripts/ci-sdk.sh" >"$tmp/out" 2>&1; then exit 1; fi
    grep -Fq "$1" "$tmp/out"
    [[ ! -e "$GITHUB_PATH" && ! -e "$GITHUB_ENV" ]]
}
unset BLOOD_SDK_URL BLOOD_SDK_SHA256
reject BLOOD_SDK_URL
export BLOOD_SDK_URL=https://invalid.example/blood.tar.gz
reject BLOOD_SDK_SHA256
export BLOOD_SDK_SHA256=short
reject '64-character'
printf '#!/bin/sh\nexit 0\n' > "$tmp/source/blood"
chmod 755 "$tmp/source/blood"
touch "$tmp/source/src/std/package.blood"
pack() {
    tar -C "$tmp/source" -czf "$tmp/archive" blood src std-store
    BLOOD_SDK_SHA256=$(shasum -a 256 "$tmp/archive" | awk '{print $1}')
}
pack
reject 'pinned archive must contain'
printf 'sysroot\n' >"$tmp/source/std-store/sysroot.k2"
pack
BLOOD_SDK_SHA256=$(printf '%064d' 0) reject FAILED
BLOOD_SDK_URL=http://invalid.example/blood.tar.gz reject 'HTTPS URL'
bash "$root/scripts/ci-sdk.sh"
sdk=$(cat "$GITHUB_PATH")
[[ -x "$sdk/blood" ]]
grep -Fxq "BLOOD_ROOT=$sdk" "$GITHUB_ENV"
grep -Fxq "BLOOD_SOURCE=$sdk/src" "$GITHUB_ENV"
echo 'Passed offline SDK selection, digest and layout checks'
