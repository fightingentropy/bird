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
        for part in ("src/std", "std-store", "stdlib-objects"):
            (sdk / part).mkdir(parents=True)
        (sdk / "src/std/package.blood").touch()
        compiler = sdk / "blood"
        compiler.write_text("#!/bin/sh\nexit 7\n")
        compiler.chmod(0o700)
        stamp = subprocess.check_output(
            ["stat", "-f", "%i:%m:%z", compiler], text=True
        ).strip()
        source = sdk / "src"
        key = subprocess.check_output(
            ["cksum"], text=True, input=f"{ROOT}\n{sdk}\n{source}\n{stamp}\n"
        ).split()[0]
        cache = base / f"bird-{key}"
        sentinel = folder / "sentinel"
        sentinel.mkdir()
        (sentinel / "keep").write_text("intact")
        env = dict(os.environ, BIRD_DUNE_CACHE=str(base), DUNE_ROOT=str(sdk), DUNE_SOURCE=str(source),
                   BIRD_DOMAIN_OUT=str(folder))
        cases = ("pages", "pages/src", "pages/package.blood", "bird/src",
                 "bird/package.blood", "bird/native", "bird/src/initializers.blood", "std", "workspace.blood")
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
        print(f"PASS {len(cases)} isolated cache guards and a contending build")


if __name__ == "__main__":
    main()
