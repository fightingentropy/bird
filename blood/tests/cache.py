"""Build staging must reject linked destinations before touching the SDK."""
from pathlib import Path
import os
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def main():
    with tempfile.TemporaryDirectory(prefix="bird-staging-") as temp:
        folder = Path(temp).resolve()
        sdk = folder / "sdk"
        base = folder / "cache"
        for part in ("src/std", "std-store"):
            (sdk / part).mkdir(parents=True)
        (sdk / "src/std/package.blood").touch()
        launcher = folder / "bin/blood"
        launcher.parent.mkdir()
        launcher.write_text('#!/bin/sh\nexport FROM_PATH=1\nexec "$BLOOD_ROOT/blood-m4" "$@"\n')
        driver = sdk / "blood-m4"
        driver.write_text('#!/bin/sh\nexec "$BLOOD_ROOT/blood" "$@"\n')
        compiler = sdk / "blood"
        compiler.write_text("""#!/bin/sh
set -eu
test "$FROM_PATH" = 1
test "$HOME" = "$ORIGINAL_HOME"
test "${XDG_CACHE_HOME:-}" = "$ORIGINAL_XDG"
test "$BLOOD_STD_STORE" = "$BLOOD_ROOT/std-store"
test "$BLOOD_OBJ_CACHE" = "${XDG_CACHE_HOME:-$HOME/.cache}/blood/objs"
exit 7
""")
        for tool in (launcher, driver, compiler):
            tool.chmod(0o700)
        source = sdk / "src"
        key = subprocess.check_output(
            ["cksum"], text=True, input=f"{ROOT}\n{sdk}\n{source}\n"
        ).split()[0]
        cache = base / f"bird-{key}-domain"
        sentinel = folder / "sentinel"
        sentinel.mkdir()
        (sentinel / "keep").write_text("intact")
        env = dict(os.environ, BIRD_BLOOD_CACHE=str(base), BLOOD_ROOT=str(sdk), BLOOD_SOURCE=str(source),
                   BIRD_DOMAIN_OUT=str(folder), BIRD_DOMAIN_PROFILE="full",
                   PATH=f"{launcher.parent}:{os.environ['PATH']}", ORIGINAL_HOME=os.environ["HOME"],
                   ORIGINAL_XDG=os.environ.get("XDG_CACHE_HOME", ""))
        cases = ("pages", "pages/src", "pages/package.blood", "bird/src",
                 "bird/package.blood", "bird/native", "bird/native/Provider.c", "bird/native/Provider.h",
                 "bird/src/initializers.blood", "bird/src/ids.blood", "bird/src/version.blood", "std", "workspace.blood")
        for name in cases:
            path = cache / "workspace" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.symlink_to(sentinel)
            try:
                result = subprocess.run(["bash", ROOT / "scripts/build.sh", "domain"], env=env,
                                        capture_output=True, text=True, timeout=10)
                assert result.returncode and f"Unexpected symlink at {path}" in result.stderr, name
                assert not (cache / "building").exists()
                assert list(sentinel.iterdir()) == [sentinel / "keep"]
                assert (sentinel / "keep").read_text() == "intact"
            finally:
                path.unlink()
        lock = cache / "building"
        lock.mkdir()
        with subprocess.Popen(["bash", ROOT / "scripts/build.sh", "domain"], env=env,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as worker:
            try:
                worker.wait(timeout=0.4)
                raise AssertionError("contending build exited without waiting")
            except subprocess.TimeoutExpired:
                assert lock.is_dir()
            finally:
                lock.rmdir()
            # The stub compiler exits 7 once the workspace becomes available.
            _, err = worker.communicate(timeout=10)
            assert worker.returncode == 7, err
            assert not lock.exists()
            assert not any((cache / part).exists() for part in ("objects", "std-store", "home", "cache"))
        print(f"PASS {len(cases)} isolated cache guards and a contending build")


if __name__ == "__main__":
    main()
