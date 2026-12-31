"""Offline comparison with the pre-migration Bird query-ID service."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
BASE = "78c60d849a66de3e72a993e1442fa7b41b989df8"


def main():
    with tempfile.TemporaryDirectory(prefix="bird-discovery-") as folder:
        base = Path(folder).resolve()
        src = base / "src"
        src.mkdir()
        for path, destination in (("query_ids.rs", "prior.rs"), ("fs_util.rs", "fs_util.rs")):
            (src / destination).write_bytes(subprocess.check_output(
                ["git", "show", f"{BASE}:crates/bird-core/src/{path}"], cwd=ROOT))
        shutil.copyfile(Path(__file__).with_suffix(".inc"), src / "main.rs")
        shutil.copyfile(ROOT / "Cargo.lock", base / "Cargo.lock")
        (base / "Cargo.toml").write_text(f"""
[package]
name="bird-discovery-replay"
version="0.0.0"
edition="2024"

[dependencies]
bird-core={{path={json.dumps(str(ROOT / "crates/bird-core"))},features=["blood"]}}
anyhow="1"
dirs="6"
regex="1"
serde={{version="1",features=["derive"]}}
serde_json="1"
tempfile="3"

[profile.release]
codegen-units=1
lto="fat"
strip="symbols"
panic="abort"
""")
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
        env = dict(os.environ, CARGO_TARGET_DIR=str(target), CARGO_NET_OFFLINE="true")
        env.pop("BIRD_PORTABLE", None)
        subprocess.run(["cargo", "build", "--offline", "--release", "-q"], cwd=base, env=env,
                       check=True)
        home = base / "empty"
        home.mkdir()
        env = dict(PATH="/usr/bin:/bin", HOME=str(home), CFFIXED_USER_HOME=str(home),
                   TMPDIR=str(home) + "/", BIRD_FEATURES_PATH=str(home / "settings.json"))
        rules = """(version 1)(allow default)(deny network*)(deny process-fork)
          (deny file-write*)(allow file-write* (subpath (param "HOME")) (literal "/dev/null"))
          (deny file-read* (regex #"/Library/Keychains/"))"""
        subprocess.run(["/usr/bin/sandbox-exec", "-D", f"HOME={home}", "-p", rules,
                        target / "release/bird-discovery-replay"], env=env, cwd=home, check=True)


if __name__ == "__main__":
    main()
