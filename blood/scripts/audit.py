"""Fail a release build for an unexpected dependency or toolchain marker."""
from pathlib import Path
import re
import subprocess
import sys

LINUX_ALLOWED = {"libc.so.6", "libcurl.so.4", "libgcc_s.so.1", "libm.so.6",
                 "libpthread.so.0", "libdl.so.2", "librt.so.1", "ld-linux-x86-64.so.2"}
MAC_ALLOWED = {
    "/usr/lib/libSystem.B.dylib", "/usr/lib/libcurl.4.dylib",
    "/System/Library/Frameworks/CoreFoundation.framework/Versions/A/CoreFoundation",
    "/System/Library/Frameworks/Security.framework/Versions/A/Security",
}
MARKERS = re.compile(rb"__rust_|rust_eh_personality|rust_begin_unwind|/rustc/|/\.cargo/registry/|libstd-[a-f0-9]{12,}|\.rs:\d+:\d+")


def dependencies(path):
    if sys.platform == "darwin":
        links = subprocess.check_output(["otool", "-L", path], text=True).splitlines()[1:]
        return {line.strip().split()[0] for line in links}
    report = subprocess.check_output(["readelf", "-dW", path], text=True)
    if "(RPATH)" in report or "(RUNPATH)" in report:
        raise SystemExit(f"Unexpected library search path in {path}")
    return set(re.findall(r"\(NEEDED\).*?\[([^\]]+)\]", report))


def audit(path):
    blob = path.read_bytes()
    if sys.platform == "darwin":
        subprocess.run(["codesign", "--verify", "--strict", path], check=True)
        unexpected = dependencies(path) - MAC_ALLOWED
    else:
        if blob[:6] != b"\x7fELF\x02\x01" or blob[18:20] != b"\x3e\x00":
            raise SystemExit(f"Expected x86_64 ELF program at {path}")
        links = dependencies(path)
        if "libcurl.so.4" not in links:
            raise SystemExit(f"Expected system libcurl in {path}")
        unexpected = links - LINUX_ALLOWED
    if unexpected or MARKERS.search(blob):
        raise SystemExit(f"Unexpected dependency or Rust marker in {path}: {unexpected}")
    print(f"{path.name}: {len(blob):,} bytes, system dependencies only, no Rust markers")


if __name__ == "__main__":
    for name in sys.argv[1:]:
        audit(Path(name))
