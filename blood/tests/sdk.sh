#!/bin/bash
# Exercise the real pins offline with a deliberately corrupted archive.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd -P)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export RUNNER_TEMP="$tmp" GITHUB_PATH="$tmp/path" GITHUB_ENV="$tmp/env" PATH="$tmp/tools:$PATH"
mkdir -p "$tmp/tools"
cat > "$tmp/tools/curl" <<'STUB'
#!/bin/sh
set -eu
while [ "$1" != --output ]; do shift; done
case "$4" in
    https://github.com/anomalyco/blood/releases/download/*) ;;
    *) exit 9 ;;
esac
printf 'corrupt\n' > "$2"
STUB
chmod +x "$tmp/tools/curl"
if bash "$root/scripts/ci-sdk.sh" >"$tmp/out" 2>&1; then exit 1; fi
grep -Fq 'FAILED' "$tmp/out"
[[ ! -e "$GITHUB_PATH" && ! -e "$GITHUB_ENV" ]]

# Substitute fixture checksums in a private copy so the layout checks run offline.
mkdir -p "$tmp/sdk/std-store"
printf '#!/bin/sh\necho "blood 0.0.29 (fixture)"\n' > "$tmp/sdk/blood"
chmod 755 "$tmp/sdk/blood"
commit=$(sed -n 's/^commit=//p' "$root/scripts/ci-sdk.sh")
src="blood-$commit"
mkdir -p "$tmp/$src/std" "$tmp/$src/pkg/ui"
printf 'std\n' > "$tmp/$src/std/package.blood"
printf 'ui\n' > "$tmp/$src/pkg/ui/package.blood"
tar -C "$tmp" -czf "$tmp/src.tgz" "$src"
cat > "$tmp/tools/curl" <<'STUB'
#!/bin/sh
set -eu
while [ "$1" != --output ]; do shift; done
cp "$RUNNER_TEMP/$2" "$2"
STUB
pack() {
    tar -C "$tmp/sdk" -czf "$tmp/sdk.tgz" blood std-store
    digest=$(shasum -a 256 "$tmp/sdk.tgz" | awk '{print $1}')
    sources=$(shasum -a 256 "$tmp/src.tgz" | awk '{print $1}')
    sed -E -e "s/digest=[0-9a-f]{64}/digest=$digest/" -e "s/^    [0-9a-f]{64}$/    $sources/" \
        "$root/scripts/ci-sdk.sh" > "$tmp/fixture.sh"
}
pack
if bash "$tmp/fixture.sh" >"$tmp/out" 2>&1; then exit 1; fi
[[ ! -e "$GITHUB_PATH" && ! -e "$GITHUB_ENV" ]]
printf 'sysroot\n' > "$tmp/sdk/std-store/sysroot.k2"
pack
bash "$tmp/fixture.sh"
sdk=$(cat "$GITHUB_PATH")
[[ -x "$sdk/blood" && -s "$sdk/src/std/package.blood" ]]
grep -Fxq "BLOOD_ROOT=$sdk" "$GITHUB_ENV"
grep -Fxq "BLOOD_SOURCE=$sdk/src" "$GITHUB_ENV"
echo 'Passed offline Blood digest and layout checks'
