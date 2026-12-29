"""Replay the original feature builders in a temporary native test program."""
from pathlib import Path
import json
import os
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
BASE = 'bed4bc158c454100b8a581ac974fe77682eeb669'


def main():
    with tempfile.TemporaryDirectory(prefix='profiles-') as work:
        work = Path(work).resolve()
        src = work / 'src'
        src.mkdir()
        for name in ('features.rs', 'fs_util.rs'):
            (src / name).write_bytes(subprocess.check_output(
                ['git', '-C', ROOT, 'show', f'{BASE}:crates/bird-core/src/{name}']))
        (src / 'main.rs').write_bytes(Path(__file__).with_suffix('.inc').read_bytes())
        (work / 'Cargo.toml').write_text(f"""
[package]
name="bird-profile-parity"
edition="2024"
version="0.0.1"

[dependencies]
anyhow="1"
bird-core={{path={json.dumps(str(ROOT/'crates/bird-core'))},features=["dune"]}}
dirs="6"
serde={{version="1",features=["derive"]}}
serde_json="1"
tempfile="3"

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
        print(f'PASS {len(sources)} environments, including precedence and invalid JSON, vs {BASE[:7]}')


if __name__ == '__main__':
    main()
