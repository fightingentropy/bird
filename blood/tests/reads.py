"""Compare historical and current service clients in one offline binary.

Only in a disposable source tree, substitute a scripted transport, fake user
ID and in-memory query ID store. Neither client can open a network connection.
"""
import argparse
from pathlib import Path
import os
import re
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
BASE = "2a69c02d94e438ebe9fc072b59e6f759e1b04ba6"
ACTIONS_BASE = "7a5b36cab13d274d8685ac4db0f865205aa36f53"


def instrument(code, actions=False):
    send = "crate::fixture::response(method,url,headers,body)" if actions else "crate::fixture::response(method,url,body)"
    replacements = [
        ("refresh_query_ids", "crate::fixture::refresh(false)"),
        ("send_request", send),
        ("query_id", 'crate::fixture::id()'),
        ("client_user_id_value", 'Ok("subject".to_owned())'),
    ]
    if actions:
        replacements.append(("ensure_client_user_id", "crate::fixture::ensure()"))
    for name, result in replacements:
        start = code.index("{", code.index("fn " + name + "("))
        end = code.index("\n    }", start)
        code = code[:start + 1] + result + code[end:]
    return code


def required(code):
    pattern = r"(?:self|client)\.query_ids\.refresh_required_with_cookies\([^;]+?\)\?"
    code, n = re.subn(pattern, "crate::fixture::refresh(true)?", code)
    assert n == 1
    return code


def action_clients(src, previous, current):
    # Keep both implementations of the service. The old read module is
    # needed to compile the historical client. Only the unused read field
    # writer is shared because it has unmangled C exports.
    for item in ("reads.rs", "reads/portable.rs"):
        destination = src / "prior" / item
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_bytes(subprocess.check_output(
            ["git", "show", f"{ACTIONS_BASE}:crates/bird-core/src/client/{item}"], cwd=ROOT))
    previous = previous.replace("mod variables;", "use crate::client::variables;")
    current.write_text(instrument(current.read_text(), True).replace(
        "mod variables;", "pub(crate) mod variables;"))
    variables = src / "client/variables.rs"
    variables.write_text(variables.read_text().replace("pub(super)", "pub(crate)"))

    # Fix only the random multipart delimiter and replace requested sleeps
    # with recorded durations in the disposable clients.
    previous = previous.replace("rand::rng().fill(&mut boundary_bytes);", "boundary_bytes.fill(42);")
    previous = previous.replace("MEDIA_PROCESSING_MAX_WAIT, thread::sleep,",
                                "MEDIA_PROCESSING_MAX_WAIT, crate::fixture::delay,")
    (src / "prior.rs").write_text(instrument(previous, True))
    for item in ["media.rs", "portable_media.rs"]:
        path = src / "client" / item
        body = path.read_text().replace("rand::rng().fill(&mut boundary_bytes);", "boundary_bytes.fill(42);")
        body = body.replace("rand::rng().fill(&mut bytes);", "bytes.fill(42);")
        body = body.replace("thread::sleep", "crate::fixture::delay")
        path.write_text(body)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--actions", action="store_true", help="Compare submissions, user lookup and media")
    actions = parser.parse_args().actions
    base = ACTIONS_BASE if actions else BASE
    binary = "bird-action-replay" if actions else "bird-read-replay"
    with tempfile.TemporaryDirectory(prefix="bird-replay-") as tmp:
        root = Path(tmp).resolve()
        src = root / "crates/bird-core/src"
        shutil.copytree(ROOT / "crates/bird-core", src.parent)
        manifest = (ROOT / "Cargo.toml").read_text()
        manifest = re.sub(r"members = \[[^]]+]", 'members = ["crates/bird-core"]', manifest)
        (root / "Cargo.toml").write_text(manifest)
        package = src.parent / "Cargo.toml"
        body = package.read_text().replace('name = "bird-core"', f'name = "{binary}"')
        for library in ["bird-curl-impersonate-sys", "sweet-cookie"]:
            body = body.replace('../' + library, str(ROOT / "crates" / library))
        package.write_text(body)
        shutil.copy(ROOT / "Cargo.lock", root)
        for path in ("domain", "pages", "scripts"):
            shutil.copytree(ROOT / "blood" / path, root / "blood" / path)

        previous = subprocess.check_output(
            ["git", "show", f"{base}:crates/bird-core/src/client.rs"], cwd=ROOT, text=True)
        # There can only be one instance of this shared trait implementation.
        start = previous.index("/// Gathers news items")
        end = previous.index("#[cfg(bird_blood)]\nfn collect_news_items", start)
        previous = previous[:start] + previous[end:]
        current = src / "client.rs"
        if actions:
            action_clients(src, previous, current)
        else:
            (src / "prior.rs").write_text(instrument(required(previous)))
            current.write_text(instrument(current.read_text()))
            adapter = src / "client/reads.rs"
            adapter.write_text(required(adapter.read_text()))
        fixture = "actions.inc" if actions else "reads.inc"
        lib = src / "lib.rs"
        code = "#![allow(dead_code,unused_imports,unused_variables,unused_mut)]\n"
        code += lib.read_text() + "\nmod prior;\n" + Path(__file__).with_name(fixture).read_text()
        (src / "main.rs").write_text(code)
        lib.unlink()
        target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
        env = dict(os.environ, CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(target),
                   BIRD_BLOOD_CACHE=str(root / "cache"))
        subprocess.run(["cargo", "build", "--release", "--offline", "--features", "blood", "-q"],
                       cwd=root, env=env, check=True)
        policy = """(version 1)(allow default)(deny network*)(deny file-write*)
                    (deny process-fork)(deny file-read* (regex #"/Library/Keychains/"))"""
        home = root / "home"
        home.mkdir()
        subprocess.run(["/usr/bin/sandbox-exec", "-p", policy, target / "release" / binary],
                       cwd=home, check=True, timeout=90, env=dict(HOME=str(home), CFFIXED_USER_HOME=str(home),
                                                      TMPDIR=str(home), PATH="/usr/bin:/bin"))


if __name__ == "__main__":
    main()
