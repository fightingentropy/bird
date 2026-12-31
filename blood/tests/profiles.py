"""Replay the original feature builders in a temporary native test program."""
import argparse
from pathlib import Path
import json
import os
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
BASE = 'bed4bc158c454100b8a581ac974fe77682eeb669'
PREVIOUS = '05ce16ff68b9cbdb77480d5814ff0e3200c2c8cc'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--previous', action='store_true',
                        help='Compare the previous Blood provider using its original serializer')
    previous = parser.parse_args().previous
    base = PREVIOUS if previous else BASE
    with tempfile.TemporaryDirectory(prefix='profiles-') as work:
        work = Path(work).resolve()
        src = work / 'src'
        src.mkdir()
        files = ['features.rs', 'fs_util.rs']
        if previous:
            # The original bird_features export and profile table are still
            # shared. Compile the old input validation and cache alongside
            # the new provider so alternate samples use the same runtime.
            (src / 'features').mkdir()
            files += ['features/portable.rs', 'feature_profiles.json']
            (work / 'build.rs').write_text('''fn main() {
    println!("cargo:rustc-check-cfg=cfg(bird_blood)");
    if std::env::var("TARGET").as_deref() == Ok("aarch64-apple-darwin")
        && std::env::var("BIRD_PORTABLE").as_deref() != Ok("1") {
        println!("cargo:rustc-cfg=bird_blood");
    }
}
''')
        for name in files:
            (src / name).write_bytes(subprocess.check_output(
                ['git', '-C', ROOT, 'show', f'{base}:crates/bird-core/src/{name}']))
        (src / 'main.rs').write_bytes(Path(__file__).with_suffix('.inc').read_bytes())
        (work / 'Cargo.toml').write_text(f"""
[package]
name="bird-profile-parity"
edition="2024"
version="0.0.1"

[dependencies]
anyhow="1"
bird-core={{path={json.dumps(str(ROOT/'crates/bird-core'))},default-features=false,features=["blood"]}}
dirs="6"
serde={{version="1",features=["derive"]}}
serde_json="1"
tempfile="3"
url="2"

[profile.release]
codegen-units=1
lto="fat"
strip="symbols"
panic="abort"
""")
        shutil.copy(ROOT / 'Cargo.lock', work)
        env = dict(os.environ, CARGO_NET_OFFLINE='true')
        env.setdefault('CARGO_TARGET_DIR', str(ROOT/'target'))
        subprocess.run(['cargo', 'build', '-q', '--offline', '--release'], env=env, cwd=work, check=True)
        binary = Path(env['CARGO_TARGET_DIR']) / 'release' / 'bird-profile-parity'
        flags = ('bookmarks','homeTimeline','tweetDetail','lists','likes','article',
                 'userTweets','following','search','tweetCreate','explore')
        sources = [None, '', '{', 'null', '{"global":[]}', '{"sets":{"search":{"bad":9}}}',
                   '{"global":{},"global":{"x":true}}',
                   json.dumps({'global':{'post_ctas_fetch_enabled':False,'env':True}}),
                   json.dumps({'sets':{op:{'env':False, 'articles_preview_enabled':True}
                                       for op in flags}})]
        for num, raw in enumerate(sources):
            local = work / f'home-{num}'
            local.mkdir()
            env = dict(PATH='/usr/bin:/bin', HOME=str(local), CFFIXED_USER_HOME=str(local),
                       TMPDIR=str(local)+'/', BIRD_FEATURES_PATH=str(local/'settings.json'))
            if num % 2:
                env['BIRD_FEATURES_CACHE'] = str(local / 'overrides.json')
            if raw is not None:
                env['BIRD_FEATURES_JSON'] = raw
            cmd = [binary, 'bench' if not num else 'test']
            if os.uname().sysname == 'Darwin':
                profile = ('(version 1)(allow default)(deny network*)(deny process-fork)'
                           f'(deny file-write* (require-not (subpath {json.dumps(str(local.resolve()))})))')
                cmd = ['/usr/bin/sandbox-exec','-p',profile,*cmd]
            subprocess.run(cmd, cwd=local, env=env, check=True, timeout=30)
        print(f'PASS {len(sources)} environments, including precedence and invalid JSON, vs {base[:7]}')


if __name__ == '__main__':
    main()
