#!/usr/bin/env python3
"""Install the native client in place of the existing Mac mini command wrapper."""
from pathlib import Path
import argparse
import ctypes
import hashlib
import os
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / "dist/bird"
TARGET = Path.home() / ".local/bin/bird"
WRAPPER = "1e0847cfaee64b2076b72379ab20704865feb595a3fc8fdcbc8ea137be688a34"

def signature(path):
    if not path.is_file() or path.is_symlink():
        raise SystemExit(f"Unrecognized file at {path}")
    meta = subprocess.check_output(["codesign", "-dv", path], text=True, stderr=subprocess.STDOUT)
    if "Identifier=org.erlin.bird.bird" not in meta.splitlines():
        raise SystemExit("Refusing unrelated executable")
    subprocess.run(["codesign","--verify","--strict",path], check=True)

def verify(path):
    signature(path)
    subprocess.run(["/usr/bin/sandbox-exec","-p","(version 1)(allow default)(deny network*)(deny file-write*)",
                    path, "--blood-self-test"], check=True, timeout=10)

def swap(src, target, replace):
    if ctypes.CDLL(None, use_errno=True).renamex_np(os.fsencode(src), os.fsencode(target), 2 if replace else 4):
        code = ctypes.get_errno()
        raise OSError(code, os.strerror(code), str(target))

def install():
    verify(APP)
    TARGET.parent.mkdir(parents=True,exist_ok=True)
    if TARGET.parent.is_symlink() or TARGET.is_symlink():
        raise SystemExit("Refusing symlink destination")
    replace = TARGET.exists()
    if replace:
        if not TARGET.is_file() or TARGET.stat().st_uid!=os.getuid():
            raise SystemExit("Expected a regular file you own")
        if hashlib.sha256(TARGET.read_bytes()).hexdigest()!=WRAPPER:
            signature(TARGET)
    with tempfile.TemporaryDirectory(dir=TARGET.parent, prefix=".bird-") as tmp:
        stage=Path(tmp)/"bird"
        shutil.copyfile(APP, stage)
        stage.chmod(0o755)
        verify(stage)
        swap(stage,TARGET,replace)
        try:
            verify(TARGET)
        except BaseException:
            if replace:
                swap(stage,TARGET,True)
            else:
                swap(TARGET,stage,False)
            raise
    print(f"Installed and verified {TARGET}")

if __name__=="__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--install",action="store_true")
    args=parser.parse_args()
    if args.install:
        install()
    else:
        verify(APP)
