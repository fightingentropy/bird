"""Compare the actual before/after read clients in one offline binary.

Only in a disposable source tree, substitute a scripted transport, fake user
ID and in-memory query ID store. Neither client can open a network connection.
"""
from pathlib import Path
import os
import re
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
BASE = "2a69c02d94e438ebe9fc072b59e6f759e1b04ba6"


def instrument(code):
    for name, result in [
        ("refresh_query_ids", "crate::fixture::refresh(false)"),
        ("send_request", "crate::fixture::response(method,url,body)"),
        ("query_id", 'crate::fixture::id()'),
        ("client_user_id_value", 'Ok("subject".to_owned())'),
    ]:
        start = code.index("{", code.index("fn " + name + "("))
        end = code.index("\n    }", start)
        code = code[:start + 1] + result + code[end:]
    return code


def required(code):
    pattern = r"(?:self|client)\.query_ids\.refresh_required_with_cookies\([^;]+?\)\?"
    code, n = re.subn(pattern, "crate::fixture::refresh(true)?", code)
    assert n == 1
    return code


def main():
    with tempfile.TemporaryDirectory(prefix="bird-replay-") as tmp:
        root = Path(tmp).resolve()
        src = root / "crates/bird-core/src"
        shutil.copytree(ROOT / "crates/bird-core", src.parent)
        manifest = (ROOT / "Cargo.toml").read_text()
        manifest = re.sub(r"members = \[[^]]+]", 'members = ["crates/bird-core"]', manifest)
        (root / "Cargo.toml").write_text(manifest)
        package = src.parent / "Cargo.toml"
        body = package.read_text().replace('name = "bird-core"', 'name = "bird-read-replay"')
        for library in ["bird-curl-impersonate-sys", "sweet-cookie"]:
            body = body.replace('../' + library, str(ROOT / "crates" / library))
        package.write_text(body)
        shutil.copy(ROOT / "Cargo.lock", root)
        for path in ("domain", "pages", "scripts"):
            shutil.copytree(ROOT / "dune" / path, root / "dune" / path)

        previous = subprocess.check_output(
            ["git", "show", f"{BASE}:crates/bird-core/src/client.rs"], cwd=ROOT, text=True)
        # There can only be one instance of this shared trait implementation.
        start = previous.index("/// Gathers news items")
        end = previous.index("#[cfg(bird_dune)]\nfn collect_news_items", start)
        (src / "prior.rs").write_text(instrument(required(previous[:start] + previous[end:])))
        current = src / "client.rs"
        current.write_text(instrument(current.read_text()))
        adapter = src / "client/reads.rs"
        adapter.write_text(required(adapter.read_text()))
        lib = src / "lib.rs"
        code = "#![allow(dead_code,unused_imports,unused_variables,unused_mut)]\n"
        code += lib.read_text() + "\nmod prior;\n" + Path(__file__).with_suffix(".inc").read_text()
        (src / "main.rs").write_text(code)
        lib.unlink()
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
        env = dict(os.environ, CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(target),
                   BIRD_DUNE_CACHE=str(root / "cache"))
        subprocess.run(["cargo", "build", "--release", "--offline", "--features", "dune", "-q"],
                       cwd=root, env=env, check=True)
        policy = """(version 1)(allow default)(deny network*)(deny file-write*)
                    (deny process-fork)(deny file-read* (regex #"/Library/Keychains/"))"""
        home = root / "home"
        home.mkdir()
        subprocess.run(["/usr/bin/sandbox-exec", "-p", policy, target / "release/bird-read-replay"],
                       cwd=home, check=True, env=dict(HOME=str(home), CFFIXED_USER_HOME=str(home),
                                                      TMPDIR=str(home), PATH="/usr/bin:/bin"))


if __name__ == "__main__":
    main()
