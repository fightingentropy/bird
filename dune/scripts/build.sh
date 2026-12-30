#!/bin/bash
# Build the standalone Mac launcher against the shared Blood SDK.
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
export PATH="$PATH:$HOME/.local/bin"
launcher=$(type -P blood) || fail "Install the blood launcher on PATH."
sdk=$(cd "${BLOOD_ROOT:-${DUNE_ROOT:-$HOME/.local/share/blood}}" && pwd -P) || fail "Set BLOOD_ROOT to the Blood SDK."
source_tree=$(cd "${BLOOD_SOURCE:-${DUNE_SOURCE:-$sdk/src}}" && pwd -P) || fail "Set BLOOD_SOURCE to Blood's src directory."
[[ -x $sdk/blood && -x $sdk/blood-m4 && -d $sdk/std-store ]] || fail "Incomplete SDK in $sdk"
[[ -f $source_tree/std/package.blood ]] || fail "Missing std in $source_tree"

export BLOOD_ROOT="$sdk" DUNE_ROOT="$sdk" BLOOD_STD_STORE="$sdk/std-store"
export BLOOD_OBJ_CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/blood/objs"
# Cargo watches the exact tools and SDK used to produce its static libraries.
if [[ $binary == domain && -n ${CARGO_MANIFEST_DIR:-} ]]; then
    printf 'cargo:rerun-if-changed=%s\n' "$launcher" "$sdk"/{blood-m4,blood,std-store/sysroot.k2} "$source_tree/std"
fi

# Scope source staging by checkout and SDK path. Never rsync directly into
# the supplied cache directory, the source checkout or the shared toolchain.
base=${BIRD_DUNE_CACHE:-$HOME/Library/Caches/org.erlin.bird.dune}
[[ $base == /* && $base != / && $base/ != */../* ]] || fail "Choose an absolute cache directory."
ancestor=$base
while [[ ! -e $ancestor ]]; do ancestor=${ancestor%/*}; ancestor=${ancestor:-/}; done
ancestor=$(cd "$ancestor" && pwd -P)
for protected in "$project" "$sdk" "$source_tree" "$BLOOD_OBJ_CACHE"; do
    [[ -d $protected ]] || continue
    protected=$(cd "$protected" && pwd -P)
    [[ $ancestor/ != "$protected/"* ]] || fail "Keep the build cache outside $protected"
done
key=$(printf '%s\n' "$project" "$sdk" "$source_tree" | cksum)
cache="$base/bird-${key%% *}"
# The provider variant omits all client, CLI and page code. Keep its
# package and generated files isolated from launcher and full builds.
provider=0
if [[ $binary == domain && ${BIRD_DOMAIN_PROFILE:-full} == provider ]]; then
    provider=1
    cache="$cache-provider"
elif [[ $binary != bird ]]; then
    cache="$cache-$binary"
fi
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
for path in "$cache/tmp" "$work"/{std,workspace.blood,bird,pages} \
            "$work"/{bird,pages}/{src,package.blood} "$work/bird"/{native,native/Remote.c,src/initializers.blood}; do
    [[ ! -L $path ]] || fail "Unexpected symlink at $path"
done

mkdir -p "$cache/tmp" "$work/bird"
printf '%s\n' 'Workspace { members: ["std", "bird"] }' > "$work/workspace.blood"
if [[ -d $work/std ]] || ! cp -cR "$source_tree/std" "$work/" 2>/dev/null; then
    rsync -rtc --delete "$source_tree/std" "$work/"
fi
if [[ $binary == domain ]]; then
    if (( provider )); then
        rsync -rtc --delete --delete-excluded \
            --include={common,catalog,operations,discovery,query_clock,query_cache,features,settings}.blood \
            --exclude='*' "$project/domain/" "$work/bird/src/"
    else
        rsync -rtc --delete "$project/domain/" "$work/bird/src/"
    fi
    python3 -IB "$project/scripts/profiles.py" "$project/../crates/bird-core/src/feature_profiles.json" \
        >"$work/bird/src/initializers.blood"
    echo 'Package { name: "bird", src: "src", ffi: Ffi { symbols: ["bird_*"] } }' >"$work/bird/package.blood"
else
    rsync -rtc --delete "$project"/{package.blood,src,native} "$work/bird/"
fi
if [[ $binary == bird-fixture ]]; then
    cp "$project/tests/fixture.c" "$work/bird/native/Remote.c"
fi
export TMPDIR="$cache/tmp/"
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
    "$launcher" build bird --release --opt 3 --lto off --emit staticlib --rt-prefix birdlogic \
        --emit-header "$dir/bird_domain.h" -o "$dir/libbird_domain.a"
    if (( provider )); then exit 0; fi
    # Page collection calls the host, which may run a Blood projection while
    # parsing the result. Use independent runtimes for the nested exports.
    mkdir -p "$work/pages"
    rsync -rtc --delete "$project/pages/" "$work/pages/src/"
    echo 'Package { name: "pages", src: "src", ffi: Ffi { symbols: ["bird_*"] } }' >"$work/pages/package.blood"
    echo 'Workspace { members: ["std", "pages"] }' >"$work/workspace.blood"
    "$launcher" build pages --release --opt 3 --lto off --emit staticlib --rt-prefix birdpages \
        --emit-header "$dir/bird_pages.h" -o "$dir/libbird_pages.a"
    exit
fi
"$launcher" build bird.main "${flags[@]}" --lto off -o "$project/dist/$binary"
codesign --force -s - --identifier "org.erlin.bird.$binary" "$project/dist/$binary"
codesign --verify --strict "$project/dist/$binary"
