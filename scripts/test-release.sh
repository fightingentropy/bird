#!/bin/bash
# Exercise the public installer entirely on local files and a throwaway home.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
dist=$(cd "${DIST_DIR:-$root/dist}" && pwd -P)
version=$(cat "$root/VERSION")
case "$(uname -s):$(uname -m)" in
    Darwin:arm64) target=aarch64-apple-darwin ;;
    Linux:x86_64) target=x86_64-unknown-linux-gnu ;;
    *) exit 1 ;;
esac
name="bird-v$version-$target"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/home"
# Keep curl settings and any live credentials out of the installer and checks.
run_install() {
    env -i HOME="$tmp/home" PATH=/usr/bin:/bin:/usr/sbin:/sbin \
        BIRD_VERSION="v$version" BIRD_RELEASE_BASE_URL="file://$dist" \
        BIRD_BINARIES="${1:-}" bash "$root/scripts/install.sh"
}
bin="$tmp/home/.local/bin"
run_install
run_install >/dev/null # upgrading a direct service in place
[[ -x "$bin/bird" && ! -e "$bin/sweet-cookie-diagnose" ]]
python3 -IB "$root/blood/scripts/audit.py" "$bin/bird"
python3 -IB - "$dist/$name.tar.gz" "$name" "$tmp/home" "$version" <<'PY'
from pathlib import Path
import hashlib
import json
import subprocess
import sys
import tarfile

archive, name, home, version = sys.argv[1:]
bird = Path(home) / ".local/bin/bird"
with tarfile.open(archive) as tar:
    metadata = json.load(tar.extractfile(name + "/SBOM.spdx.json"))
    assert metadata["spdxVersion"] == "SPDX-2.3"
    package, = metadata["packages"]
    assert package["versionInfo"] == version
    digest = hashlib.sha256(bird.read_bytes()).hexdigest()
    assert package["checksums"] == [{"algorithm": "SHA256", "checksumValue": digest}]
    assert digest in tar.extractfile(name + "/BUILD-INFO.txt").read().decode()
    assert tar.extractfile(name + "/bin/bird").read() == bird.read_bytes()
policy = "(version 1)(allow default)(deny network*)(deny file-write*)(deny process-fork)"
sandbox = ["/usr/bin/sandbox-exec", "-p", policy] if sys.platform == "darwin" else []
output = subprocess.check_output([*sandbox, bird, "transport", "--json"],
                                 env={"HOME": home}, timeout=10)
info = json.loads(output)
assert (info["mode"], info["backend"]) == ("system", "libcurl")
PY
if run_install 'bird,sweet-cookie-diagnose' >"$tmp/log" 2>&1; then exit 1; fi
grep -Fq 'only the standalone bird CLI' "$tmp/log"
if [[ $target == x86_64-unknown-linux-gnu ]]; then
    echo "Passed offline Linux release, upgrade, metadata and transport tests"
    exit 0
fi
# The routing command must never be executed to discover what it is.
if [[ -x "$root/blood/dist/bird" ]]; then
    cp "$root/blood/dist/bird" "$bin/bird"
else
    codesign --force -s - --identifier org.erlin.bird.bird "$bin/bird"
fi
cp "$bin/bird" "$tmp/original"
if run_install >"$tmp/log" 2>&1; then exit 1; fi
grep -Fq 'refusing to replace' "$tmp/log"
cmp "$tmp/original" "$bin/bird"
echo "Passed offline Mac release, upgrade, metadata, transport and launcher protection tests"
