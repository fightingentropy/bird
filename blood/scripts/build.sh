#!/bin/bash
# Build the macOS launcher, standalone service and shared provider against the shared Blood SDK.
set -euo pipefail
umask 077
fail() { printf '%s\n' "$*" >&2; exit 1; }
case "${1:-release}" in
    release) binary=bird ;;
    domain) binary=domain ;;
    service|service-fixture) binary=bird-$1 ;;
    provider) binary=provider ;;
    fixture) binary=bird-fixture ;;
    *) fail "Usage: $0 [release|fixture|domain|provider|service|service-fixture]";;
esac
case "$(uname -s):$(uname -m)" in
    Darwin:arm64)
        platform=macos-native
        default_cache="$HOME/Library/Caches/org.erlin.bird.blood"
        cpu=apple-m4 ;;
    Linux:x86_64)
        platform=linux-native
        default_cache="${XDG_CACHE_HOME:-$HOME/.cache}/bird"
        cpu=generic
        [[ $binary != bird-fixture ]] || fail "The SSH client is macOS only."
        if [[ $binary == bird ]]; then binary=bird-service; fi ;;
    *) fail "Build on Apple silicon macOS or x86_64 Linux." ;;
esac
project=$(cd "$(dirname "$0")/.." && pwd -P)
export PATH="$PATH:$HOME/.local/bin"
launcher=$(type -P blood) || fail "Install the blood launcher on PATH."
sdk=$(cd "${BLOOD_ROOT:-$HOME/.local/share/blood}" && pwd -P) || fail "Set BLOOD_ROOT to the Blood SDK."
source_tree=$(cd "${BLOOD_SOURCE:-$sdk/src}" && pwd -P) || fail "Set BLOOD_SOURCE to Blood's src directory."
[[ -x $sdk/blood && -d $sdk/std-store ]] || fail "Incomplete SDK in $sdk"
[[ -f $source_tree/std/package.blood ]] || fail "Missing std in $source_tree"

export BLOOD_ROOT="$sdk" BLOOD_STD_STORE="$sdk/std-store"
export BLOOD_OBJ_CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/blood/objs"
# Scope source staging by checkout and SDK path. Never rsync directly into
# the supplied cache directory, the source checkout or the shared toolchain.
base=${BIRD_BLOOD_CACHE:-$default_cache}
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
elif [[ $binary == provider ]]; then
    cache="$cache-standalone"
elif [[ $binary != bird ]]; then
    cache="$cache-$binary"
fi
work="$cache/workspace"
[[ ! -L $cache && ! -L $work ]] || fail "Cache symlinks are unsupported."
mkdir -p "$cache"
# Bird and X share this SDK cache. Wait for a concurrent build to release
# its workspace, and never evict a lock held by another process.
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
            "$work"/{bird,pages}/{src,package.blood} "$work/bird"/{native,native/Remote.c,native/Provider.c,native/Provider.h,src/initializers.blood,src/ids.blood,src/version.blood}; do
    [[ ! -L $path ]] || fail "Unexpected symlink at $path"
done

mkdir -p "$cache/tmp" "$work/bird"
printf '%s\n' 'Workspace { members: ["std", "bird"] }' > "$work/workspace.blood"
if [[ $platform != macos-native || -d $work/std ]] || ! cp -cR "$source_tree/std" "$work/" 2>/dev/null; then
    rsync -rtc --delete "$source_tree/std" "$work/"
fi
if [[ $binary == bird-service* ]]; then
    rsync -rtc --delete "$project/service/" "$work/bird/"
    version=$(cat "$project/../VERSION")
    [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || fail "Invalid Bird VERSION"
    printf 'namespace bird\nconst RELEASE_VERSION:str="%s"\nconst NATIVE_PLATFORM:str="%s"\n' "$version" "$platform" > "$work/bird/src/version.blood"
    # The service calls these modules directly. Export wrappers belong only
    # in static libraries and would force the standalone ARM64 build to LLVM.
    for source in "$project/domain/"{arguments,bookmarks,catalog,chronology,cli,commands,common,discovery,help,limits,multipart,operations,output,panels,query_cache,query_clock,status,threads}.blood; do
        sed '/^@export("bird_[a-z_]*")$/d' "$source" > "$work/bird/src/${source##*/}"
    done
    python3 -IB "$project/scripts/provider.py" "$project/../crates/bird-core/src/query_ids/profiles.json" \
        >"$work/bird/src/ids.blood"
    mkdir -p "$work/bird/native"
    cp "$project/native/Provider.h" "$work/bird/native/"
    if [[ $binary == bird-service-fixture ]]; then
        cp "$project/tests/ServiceFixture.c" "$work/bird/native/Provider.c"
    else
        cp "$project/native/Provider.c" "$work/bird/native/"
    fi
    BIRD_DOMAIN_OUT="$work/bird/native" bash "$project/scripts/build.sh" provider
elif [[ $binary == provider ]]; then
    rsync -rtc --delete "$project/provider/" "$work/bird/src/"
    cp "$project/domain/"{common,features,settings}.blood "$work/bird/src/"
    python3 -IB "$project/scripts/profiles.py" "$project/../crates/bird-core/src/feature_profiles.json" \
        >"$work/bird/src/initializers.blood"
    python3 -IB "$project/scripts/provider.py" "$project/../crates/bird-core/src/query_ids/profiles.json" \
        >"$work/bird/src/ids.blood"
    echo 'Package { name: "bird", src: "src", caps: [.Env,.Fs], ffi: Ffi { symbols: ["bird_*"] } }' >"$work/bird/package.blood"
elif [[ $binary == domain ]]; then
    if (( provider )); then
        rsync -rtc --delete --delete-excluded \
            --include={common,catalog,catalog_ffi,operations,discovery,query_clock,query_cache,features,settings}.blood \
            --exclude='*' "$project/domain/" "$work/bird/src/"
    else
        rsync -rtc --delete "$project/domain/" "$work/bird/src/"
    fi
    python3 -IB "$project/scripts/profiles.py" "$project/../crates/bird-core/src/feature_profiles.json" \
        >"$work/bird/src/initializers.blood"
    echo 'Package { name: "bird", src: "src", ffi: Ffi { symbols: ["bird_*"] } }' >"$work/bird/package.blood"
else
    rsync -rtc --delete --exclude=Provider.c --exclude=Provider.h "$project"/{package.blood,src,native} "$work/bird/"
fi
if [[ $binary == bird-fixture ]]; then
    cp "$project/tests/fixture.c" "$work/bird/native/Remote.c"
fi
export TMPDIR="$cache/tmp/"
export BLOOD_OFFLINE=1 BLOOD_CPU="${BLOOD_CPU:-$cpu}" BLOOD_JOBS="${BLOOD_JOBS:-7}"
unset BLOOD_DB BLOOD_DAEMON BLOOD_ONESHOT BLOOD_MACHO_MEMORY BLOOD_DIRECT_LD BLOOD_RELEASE_CC
if [[ $platform == macos-native ]]; then
    SDKROOT=$(xcrun --sdk macosx --show-sdk-path)
    BLOOD_CC=$(xcrun --find clang)
    export SDKROOT
else
    BLOOD_CC=${BLOOD_CC:-$(command -v clang)}
fi
export BLOOD_CC
cd "$work"
[[ ! -L $project/dist && ! -L $project/dist/$binary ]] || fail "Refusing symlinked output."
mkdir -p "$project/dist"
if [[ $binary == provider ]]; then
    dir=${BIRD_DOMAIN_OUT:-$project/dist}
    [[ $dir == /* && -d $dir && ! -L $dir && ! -L $dir/bird_provider.h && ! -L $dir/libbird_provider.a ]] || fail "Refusing unsafe provider output directory."
    # The C header and static archive require Blood’s LLVM backend.
    "$launcher" build bird --release --opt 3 --lto off --emit staticlib --rt-prefix birdprovider \
        --emit-header "$dir/bird_provider.h" -o "$dir/libbird_provider.a"
    exit 0
fi
if [[ $binary == domain ]]; then
    dir=${BIRD_DOMAIN_OUT:-$project/dist}
    # The C header and static archive require Blood’s LLVM backend.
    "$launcher" build bird --release --opt 3 --lto off --emit staticlib --rt-prefix birdlogic \
        --emit-header "$dir/bird_domain.h" -o "$dir/libbird_domain.a"
    if (( provider )); then exit 0; fi
    # Page collection calls the host, which may run a Blood projection while
    # parsing the result. Use independent runtimes for the nested exports.
    mkdir -p "$work/pages"
    rsync -rtc --delete "$project/pages/" "$work/pages/src/"
    echo 'Package { name: "pages", src: "src", ffi: Ffi { symbols: ["bird_*"] } }' >"$work/pages/package.blood"
    echo 'Workspace { members: ["std", "pages"] }' >"$work/workspace.blood"
    # The C header and static archive require Blood’s LLVM backend.
    "$launcher" build pages --release --opt 3 --lto off --emit staticlib --rt-prefix birdpages \
        --emit-header "$dir/bird_pages.h" -o "$dir/libbird_pages.a"
    exit
fi
# Blood selects its direct ARM64 emitter with --dev, independently of the app profile.
# Retry only an explicit backend refusal. Keep source, linker and signing failures visible.
build_executable() {
    local entry=$1 dest=$2 backend=${BLOOD_BACKEND:-auto} message status
    case "$backend" in
        auto|arm64|llvm) ;;
        *) echo 'BLOOD_BACKEND must be auto, arm64 or llvm' >&2; return 2 ;;
    esac
    if [[ $platform == linux-native ]]; then
        [[ $backend != arm64 ]] || fail "ARM64 cannot target Linux x86_64."
        backend=llvm
    fi
    if [[ $backend != llvm ]]; then
        # libllvm supplies standalone shims. The app still uses direct ARM64.
        if message=$(BLOOD_DEV_BACKEND=arm64 BLOOD_DEV_STRICT=1 BLOOD_RELEASE_CC=libllvm "$launcher" build "$entry" \
                --dev --emit exe --no-fallback --lto off -o "$dest" 2>&1); then
            printf '%s\n' "$message"
            return 0
        else
            status=$?
        fi
        printf '%s\n' "$message" >&2
        [[ $backend == auto && $status -lt 128 ]] || return "$status"
        case "$message" in
            *'native dev backend refused for this build (--no-fallback)'*|\
            *'native dev backend fell back to LLVM (--no-fallback)'*|\
            *'rejected emit: application cannot be fully compiled:'*'(standalone arm64)'*|\
            *'rejected emit: no direct functions:'*' (dev)'*|\
            *'rejected emit: unsupported:'*' (dev)'*|\
            *'rejected emit: layout overflow:'*' (dev)'*|\
            *'rejected emit: unsupported:'*' (standalone arm64)'*|\
            *'rejected emit: layout overflow:'*' (standalone arm64)'*|\
            *'rejected emit: unsupported function relocation (standalone arm64)'*|\
            *'C callback target needs a trampoline (standalone arm64)'*) ;;
            *) return "$status" ;;
        esac
        echo 'Blood ARM64 backend declined this executable. Retrying with LLVM.' >&2
    fi
    BLOOD_DEV_BACKEND=llvm BLOOD_DEV_STRICT=0 "$launcher" build "$entry" \
        --release --opt 3 --emit exe --lto off -o "$dest"
}

build_executable bird.main "$project/dist/$binary"
if [[ $platform == macos-native ]]; then
    codesign --force -s - --identifier "org.erlin.bird.$binary" "$project/dist/$binary"
    codesign --verify --strict "$project/dist/$binary"
fi
