"""Check the Blood launcher without an account, a network, or a live host."""
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
FIXTURE = ROOT / "dist/bird-fixture"
PREFIX = 'export PATH="$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"; exec "$HOME/.local/bin/bird"'
CASES = [
    [], ["--help"], ["bookmarks", "--json"], ["user-tweets", "test", "-n", "100"],
    ["search", "A long query with spaces and 'quotes'"],
    ["one", "", " ", "'", '""', "'''", "\t", "\\", "\n", "trailing\n\n"],
    ["line\nbreak", "カタカナ", "🍐", "/*", "$HOME", ";", "a||b", "a&b", ">", "é"],
    ["-p", "--", "/", "'\"\\", "100% complete", "arg"*3000],
]
RULES = "(version 1)(allow default)(deny network*)(deny file-write*)"

def check(path):
    # Neither release nor mock should start SSH in the self-test.
    subprocess.run(["/usr/bin/sandbox-exec", "-p", RULES, path, "--blood-self-test"],
                   timeout=5, check=True)

def suite():
    check(FIXTURE)
    check(ROOT / "dist/bird")
    with tempfile.TemporaryDirectory(prefix="bird-test.") as tmp:
        fake = Path(tmp)/".local/bin/bird"
        fake.parent.mkdir(parents=True)
        fake.write_text("#!/bin/sh\nprintf '%s\\0' \"$@\"\nexit 37\n")
        fake.chmod(0o700)
        for local in (True, False):
            env = dict(PATH="/usr/bin:/bin", HOME=tmp)
            if local:
                env["TEST_LAN"]="1"
            for case in CASES:
                proc = subprocess.run([FIXTURE, *case], env=env, capture_output=True, timeout=5)
                assert proc.returncode == 19
                host, command = proc.stdout.decode().split("\n", 1)
                assert host == ("m4mini" if local else "m4mini-ts")
                assert command.startswith(PREFIX)
                assert command.count(PREFIX)==1
                # Evaluate only these synthetic cases with a disposable, local stub.
                for shell in ("/bin/sh", "/bin/zsh"):
                    run = subprocess.run(["/usr/bin/sandbox-exec","-p",RULES,shell,"-f","-c",command],
                                         env=env, cwd=tmp, capture_output=True, timeout=5)
                    assert run.returncode==37, run.stderr
                    assert run.stdout == b"".join(x.encode()+b"\0" for x in (case or [""]))
    print(f"Passed {len(CASES)*4} shell and route checks and both self-tests")

if __name__ == "__main__":
    suite()
