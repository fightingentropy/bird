#!/bin/bash
# Build the standalone Mac launcher against the shared Dune SDK.
set -euo pipefail
umask 077
fail() { printf '%s\n' "$*" >&2; exit 1; }
case "${1:-release}" in
    release) binary=bird; flags=(--release --opt 3);;
    domain) binary=domain; flags=(--release --opt 3);;
    fixture) binary=bird-fixture; flags=(--release --opt 3);;
    *) fail "Usage: $0 [release|fixture|domain]";;
esac
[[ $(uname -s) == Darwin && $(uname -m) == arm64 ]] || fail "Build on an Apple silicon Mac."
project=$(cd "$(dirname "$0")/.." && pwd -P)
sdk=$(cd "${DUNE_ROOT:-$HOME/.local/share/blood-dune}" && pwd -P) || fail "Set DUNE_ROOT to the Dune SDK."
source_tree=$(cd "${DUNE_SOURCE:-$sdk/src}" && pwd -P) || fail "Set DUNE_SOURCE to Blood's src directory."
[[ -x $sdk/blood && -d $sdk/std-store && -d $sdk/stdlib-objects ]] || fail "Incomplete SDK in $sdk"
[[ -f $source_tree/std/package.blood ]] || fail "Missing std in $source_tree"

# Scope writable state by checkout and SDK revision. Never rsync directly into
# the supplied cache directory, the source checkout or the shared toolchain.
base=${BIRD_DUNE_CACHE:-$HOME/Library/Caches/org.erlin.bird.dune}
[[ $base == /* && $base != / && $base/ != */../* ]] || fail "Choose an absolute cache directory."
ancestor=$base
while [[ ! -e $ancestor ]]; do ancestor=${ancestor%/*}; ancestor=${ancestor:-/}; done
ancestor=$(cd "$ancestor" && pwd -P)
for protected in "$project" "$sdk" "$source_tree"; do
    [[ -d $protected ]] || continue
    protected=$(cd "$protected" && pwd -P)
    [[ $ancestor/ != "$protected/"* ]] || fail "Keep the build cache outside $protected"
done
key=$(printf '%s\n' "$project" "$sdk" "$source_tree" "$(stat -f '%i:%m:%z' "$sdk/blood")" | cksum)
cache="$base/bird-${key%% *}"
work="$cache/workspace"
[[ ! -L $cache && ! -L $work ]] || fail "Cache symlinks are unsupported."
mkdir -p "$cache"
# Bird and X use independent Cargo target directories but share this SDK
# cache. Wait for a concurrent build to release its workspace. Never evict
# a lock held by another process, including an abandoned one.
attempts=0
until mkdir "$cache/building" 2>/dev/null; do
    [[ ! -L $cache/building && $attempts -lt 300 ]] || fail "Cache busy. Check for a running build in $cache"
    attempts=$((attempts + 1))
    sleep 0.1
done
trap 'rmdir "$cache/building"' EXIT

# All package roots and direct write destinations must stay inside this
# checkout's cache, including the nested pagination runtime.
for path in "$cache"/{home,tmp,cache} "$work"/{std,workspace.blood,bird,pages} \
            "$work"/{bird,pages}/{src,package.blood} "$work/bird"/{native,native/Remote.c,src/initializers.blood}; do
    [[ ! -L $path ]] || fail "Unexpected symlink at $path"
done

# APFS clones keep the SDK read-only and give each build its own writable cache.
seed_cache() {
    [[ ! -L $2 ]] || fail "Unexpected symlink at $2"
    if [[ ! -d $2 ]]; then
        local scratch
        scratch=$(mktemp -d "$cache/seed.XXXXXXXX")
        cp -cR "$1" "$scratch/files" || { mkdir -p "$scratch/files"; cp -R "$1/." "$scratch/files/"; }
        mv "$scratch/files" "$2"
        rmdir "$scratch"
    fi
}
seed_cache "$sdk/std-store" "$cache/std-store"
seed_cache "$sdk/stdlib-objects" "$cache/objects"
mkdir -p "$cache"/{home,tmp,cache} "$work/bird"
printf '%s\n' 'Workspace { members: ["std", "bird"] }' > "$work/workspace.blood"
if [[ -d $work/std ]] || ! cp -cR "$source_tree/std" "$work/" 2>/dev/null; then
    rsync -rtc --delete "$source_tree/std" "$work/"
fi
if [[ $binary == domain ]]; then
    rsync -rtc --delete "$project/domain/" "$work/bird/src/"
    python3 -IB "$project/scripts/profiles.py" "$project/../crates/bird-core/src/feature_profiles.json" \
        >"$work/bird/src/initializers.blood"
    echo 'Package { name: "bird", src: "src", ffi: Ffi { symbols: ["bird_*"] } }' >"$work/bird/package.blood"
else
    rsync -rtc --delete "$project"/{package.blood,src,native} "$work/bird/"
fi
if [[ $binary == bird-fixture ]]; then
    cp "$project/tests/fixture.c" "$work/bird/native/Remote.c"
fi
export PATH="/opt/homebrew/opt/llvm/bin:/opt/homebrew/bin:$PATH"
export HOME="$cache/home" TMPDIR="$cache/tmp/" XDG_CACHE_HOME="$cache/cache"
export BLOOD_STD_STORE="$cache/std-store" BLOOD_OBJ_CACHE="$cache/objects"
export BLOOD_OFFLINE=1 BLOOD_CPU=apple-m4 BLOOD_JOBS="${BLOOD_JOBS:-7}"
unset BLOOD_DB BLOOD_DAEMON BLOOD_ONESHOT BLOOD_MACHO_MEMORY BLOOD_DIRECT_LD BLOOD_RELEASE_CC
SDKROOT=$(xcrun --sdk macosx --show-sdk-path)
BLOOD_CC=$(xcrun --find clang)
export SDKROOT BLOOD_CC
cd "$work"
[[ ! -L $project/dist && ! -L $project/dist/$binary ]] || fail "Refusing symlinked output."
mkdir -p "$project/dist"
if [[ $binary == domain ]]; then
    dir=${BIRD_DOMAIN_OUT:-$project/dist}
    "$sdk/blood" build bird --release --opt 3 --lto off --emit staticlib --rt-prefix birdlogic \
        --emit-header "$dir/bird_domain.h" -o "$dir/libbird_domain.a"
    # Page collection calls the host, which may run a Dune projection while
    # parsing the result. Use independent runtimes for the nested exports.
    mkdir -p "$work/pages"
    rsync -rtc --delete "$project/pages/" "$work/pages/src/"
    echo 'Package { name: "pages", src: "src", ffi: Ffi { symbols: ["bird_*"] } }' >"$work/pages/package.blood"
    echo 'Workspace { members: ["std", "pages"] }' >"$work/workspace.blood"
    "$sdk/blood" build pages --release --opt 3 --lto off --emit staticlib --rt-prefix birdpages \
        --emit-header "$dir/bird_pages.h" -o "$dir/libbird_pages.a"
    exit
fi
"$sdk/blood" build bird.main "${flags[@]}" --lto off -o "$project/dist/$binary"
codesign --force -s - --identifier "org.erlin.bird.$binary" "$project/dist/$binary"
codesign --verify --strict "$project/dist/$binary"
