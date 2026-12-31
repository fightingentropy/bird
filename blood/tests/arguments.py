"""Compare service help, malformed arguments and exit codes without dispatch."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import pty
import select
from statistics import median
import subprocess
import tempfile
import termios
from threading import Event, Thread
from time import perf_counter_ns

COMMANDS = (
    "check transport whoami tweet reply unbookmark follow unfollow likes following followers "
    "about bookmarks lists list-timeline news trending query-ids home read replies thread "
    "search mentions user-tweets"
).split()

PROFILE = """(version 1)(allow default)
(deny network*)(deny process-fork)(deny file-write*)
(deny file-read* (regex #"/Library/Keychains/"))
(deny mach-lookup (global-name "com.apple.securityd"))"""


def cases():
    for option in ("--help", "-h", "--version", "-V", "help"):
        yield (option,), 0
    yield ("help", "help"), 0
    for cmd in COMMANDS:
        yield (cmd, "--help"), 0
        yield ("help", cmd), 0
    for args in (("123",), ("https://x.com/example/status/101",),
                 ("--media", "ignored", "123"), ("--quote-depth", "12", "123"),
                 ("--quote-depth=12", "123")):
        yield (*args, "--help"), 0
    # Invalid read limits and targets stop before accessing any account.
    for cmd in ("likes", "bookmarks", "lists", "home", "news", "followers", "mentions"):
        yield (cmd, "--count", "0"), 2
    for args in (
        ("search", "test", "--count", "0"), ("bookmarks", "--max-pages", "1"),
        ("bookmarks", "--max-pages", "0"), ("bookmarks", "--folder-id", "oops"),
        ("list-timeline", "bad", "--max-pages", "0"), ("list-timeline", "bad", "--count", "0"),
        ("trending", "--tweets-per-item", "0"),
        ("following", "--cursor", "cursor", "--max-pages", "1"),
        ("user-tweets", "fixture", "--max-pages", "11"), ("user-tweets", "fixture", "--count", "201"),
        ("replies", "1", "--max-pages", "0"), ("thread", "1", "--max-pages", "0"),
    ):
        yield args, 2
    # These syntax errors stop before any command context is created.
    for args in (
        (), ("--bad",), ("help", "unknown"), ("read",), ("tweet",), ("reply", "1"),
        ("read", "--no-emoj"), ("thread", "--json", "--json"), ("home", "-n"),
        ("news", "--json=true"), ("search", "q", "second"),
        ("home", "--count", "-1"), ("likes", "--count=18446744073709551616"),
        ("home", "--cookie-source", "other"), ("--timeout=x", "home", "--timeout=9"),
        ("--credentials-fd=4294967296", "check"), ("--credentials-stdin", "--credentials-fd=2", "check"),
        ("--chrome-profile=" + "large" * 8192, "read", "--missing"),
        ("search", "東京🐦" * 8192, "--count=bad"),
        ("--auth-token", "fixture", "check"), ("--ct0", "fixture", "check"),
        ("read", b"\xff"), (b"\xff", "--missing"), ("bookmarks", b"--cursor=\xff"),
        ("help", "help", "--help"), ("--trust-project-config", "likes", "--count=bad"),
    ):
        yield args, 2


def invoke(exe, args, status, mode, home, payload=None):
    env = dict(PATH="/usr/bin:/bin", HOME=home, TMPDIR=home + "/", CFFIXED_USER_HOME=home,
               TERM="xterm-256color")
    terminal = mode in ("tty", "no-color-tty")
    if mode == "no-color-tty":
        env["NO_COLOR"] = "1"
    if mode == "force":
        env["CLICOLOR_FORCE"] = "1"
    if terminal:
        master, slave = pty.openpty()
        # Compare the bytes actually emitted to a terminal. On Darwin,
        # output translation can insert a second CR at a PTY buffer boundary.
        attrs = termios.tcgetattr(slave)
        attrs[1] &= ~termios.OPOST
        termios.tcsetattr(slave, termios.TCSANOW, attrs)
        data = bytearray()
        done = Event()
        os.set_blocking(master, False)

        def drain():
            # The PTY may fill before a colorized help screen is complete.
            # Darwin can discard unread output when the final slave closes.
            # Hold the parent descriptor until the child has exited and the
            # entire output queue has drained, including the last short read.
            while True:
                exited = done.is_set()
                try:
                    block = os.read(master, 4096)
                except BlockingIOError:
                    if exited:
                        return
                    select.select([master], [], [], 0.005)
                    continue
                if not block:
                    return
                data.extend(block)

        reader = Thread(target=drain)
        reader.start()
    try:
        start = perf_counter_ns()
        p = subprocess.run(["/usr/bin/sandbox-exec", "-p", PROFILE, exe, *args],
                           stdin=subprocess.DEVNULL if payload is None else None, input=payload, env=env, cwd=home,
                           stdout=slave if terminal and status == 0 else subprocess.PIPE,
                           stderr=slave if terminal and status != 0 else subprocess.PIPE,
                           timeout=5)
        elapsed = (perf_counter_ns() - start) / 1e6
        if terminal:
            done.set()
            reader.join()
            streams = (bytes(data), p.stderr) if status == 0 else (p.stdout, bytes(data))
        else:
            streams = p.stdout, p.stderr
        assert p.returncode == status, (args, mode, p.returncode, status)
        assert streams[int(status != 0)] and not streams[1 - int(status != 0)], (args, mode, status)
        return streams, elapsed
    finally:
        if terminal:
            done.set()
            reader.join()
            os.close(slave)
            os.close(master)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("before", "after"):
        parser.add_argument("--" + name, type=Path, required=True)
    opts = parser.parse_args()
    report = dict(binaries=[], cases=0, median_ms={}, samples_ms={})
    with tempfile.TemporaryDirectory(prefix="bird-arguments-") as directory:
        root = Path(directory).resolve()
        home = root / "empty-home"
        home.mkdir()
        binaries = []
        for name, path in (("before", opts.before), ("after", opts.after)):
            path = path.resolve(strict=True)
            report["binaries"].append(dict(bytes=path.stat().st_size,
                                           sha256=sha256(path.read_bytes()).hexdigest()))
            # Keep argv[0] the same for usage lines in both builds.
            exe = root / name / "bird"
            exe.parent.mkdir()
            exe.symlink_to(path)
            binaries.append(exe)
        digest = sha256()
        for args, status in cases():
            for mode in ("pipe", "force", "tty", "no-color-tty"):
                a, b = [invoke(exe, args, status, mode, str(home))[0] for exe in binaries]
                assert a == b, (args, mode, a[int(status != 0)][:120], b[int(status != 0)][:120])
                digest.update(a[int(status != 0)])
                report["cases"] += 1
        # Feed only incomplete or over-limit fixtures. Both must fail before
        # any command opens a config file, account, or service.
        for args in (("--credentials-stdin", "check"), ("check", "--credentials-fd", "0")):
            for fixture in (b'{"authToken":"private-canary","unknown":true}', b"private-canary"*1300):
                a, b = [invoke(exe, args, 1, "pipe", str(home), fixture)[0] for exe in binaries]
                assert a == b and b"private-canary" not in b[1]
                digest.update(a[1])
                report["cases"] += 1
        report["transcript_sha256"] = digest.hexdigest()
        # The old binary echoed accidental values for these invalid controls.
        # Only the new binary is expected to redact them.
        report["redacted"] = 0
        for args in (("--credentials-stdin=private-canary", "check"),
                     ("--credentials-fd=private-canary", "check"),
                     ("check", "--credentials-fd", "private-canary"),
                     (b"--credentials-stdin=private-canary\xff", "check")):
            for mode in ("pipe", "force", "tty", "no-color-tty"):
                (_, err), _ = invoke(binaries[1], args, 2, mode, str(home))
                assert b"private-canary" not in err and b"[REDACTED]" in err
                report["redacted"] += 1
        for args in (("--help",), ("bookmarks", "--help"), ("--version",)):
            values = [[], []]
            for turn in range(12):
                for which in (turn % 2, 1 - turn % 2):
                    _, elapsed = invoke(binaries[which], args, 0, "pipe", str(home))
                    if turn:
                        values[which].append(elapsed)
            report["samples_ms"][" ".join(args)] = values
            report["median_ms"][" ".join(args)] = list(map(median, values))
        report["timing"] = "11 alternating pairs after warmup, including sandbox startup and exit"
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
