#!/bin/bash
# The GitHub CLI runs directly. The local pair keeps the SSH launcher separate.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd -P)
case "$(uname -s):$(uname -m)" in
    Darwin:arm64) target=aarch64-apple-darwin; cpu=apple-m1 ;;
    Linux:x86_64) target=x86_64-unknown-linux-gnu; cpu=generic ;;
    *) echo "Build on Apple silicon macOS or x86_64 Linux." >&2; exit 1 ;;
esac
[[ ${TARGET_TRIPLE:-$target} == "$target" ]] || {
    echo "Build releases on the matching host." >&2
    exit 1
}
case "${1:-}" in
    --release)
        name="bird-v$(cat "$here/../VERSION")-$target"
        dir=${DIST_DIR:-"$here/../dist"}
        # Ship a baseline build even on newer developer machines.
        BLOOD_CPU="$cpu" bash "$here/scripts/build.sh" service
        python3 -IB "$here/scripts/audit.py" "$here/dist/bird-service"
        ;;
    "")
        [[ $target == aarch64-apple-darwin ]] || { echo "Use --release on Linux." >&2; exit 1; }
        name=bird-blood-macos-arm64
        dir=${DIST_DIR:-"$here/dist"}
        for target in release service; do bash "$here/scripts/build.sh" "$target"; done
        python3 -IB "$here/scripts/audit.py" "$here/dist/bird" "$here/dist/bird-service"
        ;;
    *) echo "Usage: $0 [--release]" >&2; exit 1 ;;
esac
mkdir -p "$dir"
dir=$(cd "$dir" && pwd -P)
tmp=$(mktemp -d "$dir/.bird-package.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
package="$tmp/$name"
mkdir -p "$package"
if [[ ${1:-} == --release ]]; then
    mkdir "$package/bin"
    install -m 755 "$here/dist/bird-service" "$package/bin/bird"
    install -m 644 "$here/../README.md" "$package/"
    python3 -IB "$here/scripts/metadata.py" "$package" "$target" "$cpu"
else
    install -m 755 "$here/dist/bird" "$tmp/$name/bird"
    install -m 755 "$here/dist/bird-service" "$tmp/$name/bird-service"
    install -m 644 "$here/README.md" "$package/"
fi
install -m 644 "$here/../LICENSE" "$here/../NOTICE" "$package/"
sdk=${BLOOD_ROOT:-$HOME/.blood/toolchains/v0.0.29}
for notice in LICENSE THIRD-PARTY-NOTICES.md UNICODE-LICENSE.txt; do
    if [[ -f "$sdk/$notice" ]]; then
        printf '\nBlood SDK %s\n\n' "$notice" >> "$package/NOTICE"
        cat "$sdk/$notice" >> "$package/NOTICE"
    fi
done
COPYFILE_DISABLE=1 tar -C "$tmp" -czf "$tmp/$name.tar.gz" "$name"
if [[ $target == aarch64-apple-darwin ]]; then
    (cd "$tmp" && shasum -a 256 "$name.tar.gz" > "$name.tar.gz.sha256")
else
    (cd "$tmp" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
fi
mv -f "$tmp/$name.tar.gz" "$tmp/$name.tar.gz.sha256" "$dir/"
printf 'Built %s/%s.tar.gz\n' "$dir" "$name"
